#[cfg(any(unix, windows))]
use rsi_directory_picker_api::{Failure, LocalApp, LocalAppCategory, OpenAppRequest, Result};
#[cfg(any(unix, windows))]
use std::{
    ffi::{OsStr, OsString},
    path::{Path, PathBuf},
    process::Stdio,
    sync::OnceLock,
    time::Duration,
};
#[cfg(any(unix, windows))]
use tokio::process::Command;
#[cfg(any(unix, windows))]
use tokio_util::sync::CancellationToken;

fn present(name: &str) -> bool {
    std::env::var_os(name).is_some_and(|value| !value.is_empty())
}

pub(super) fn available() -> bool {
    graphical_session() && !present("SSH_CONNECTION") && !present("SSH_TTY")
}

#[cfg(target_os = "linux")]
fn wsl() -> bool {
    static DETECTED: std::sync::LazyLock<bool> = std::sync::LazyLock::new(|| {
        present("WSL_INTEROP")
            || present("WSL_DISTRO_NAME")
            || std::fs::read_to_string("/proc/sys/kernel/osrelease")
                .is_ok_and(|release| wsl_kernel(&release))
    });
    *DETECTED
}

#[cfg(target_os = "linux")]
fn wsl_kernel(release: &str) -> bool {
    release.to_ascii_lowercase().contains("microsoft")
}

#[cfg(not(target_os = "linux"))]
fn wsl() -> bool {
    false
}

fn graphical_session() -> bool {
    cfg!(any(windows, target_os = "macos"))
        || (cfg!(target_os = "linux")
            && (wsl() || present("DISPLAY") || present("WAYLAND_DISPLAY")))
}

#[cfg(any(unix, windows))]
fn command(program: impl AsRef<OsStr>) -> Command {
    let mut command = detached_command(program);
    command.kill_on_drop(true);
    command
}

#[cfg(any(unix, windows))]
fn detached_command(program: impl AsRef<OsStr>) -> Command {
    let mut command = Command::new(program);
    command
        .env_clear()
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    for key in [
        "PATH",
        "HOME",
        "SystemRoot",
        "WINDIR",
        "USERPROFILE",
        "LOCALAPPDATA",
        "APPDATA",
        "ProgramFiles",
        "ProgramFiles(x86)",
        "DISPLAY",
        "WAYLAND_DISPLAY",
        "XDG_RUNTIME_DIR",
        "DBUS_SESSION_BUS_ADDRESS",
        "XAUTHORITY",
        "WSL_INTEROP",
        "WSL_DISTRO_NAME",
    ] {
        if let Some(value) = std::env::var_os(key) {
            command.env(key, value);
        }
    }
    command
}

#[cfg(any(unix, windows))]
fn explorer_uri(path: &str) -> Result<String> {
    use std::fmt::Write;
    let path = path.replace('\\', "/");
    let (prefix, rest) = if let Some(unc) = path.strip_prefix("//") {
        ("file://", unc)
    } else if path.as_bytes().get(1..3) == Some(b":/") && path.as_bytes()[0].is_ascii_alphabetic() {
        ("file:///", path.as_str())
    } else {
        return Err(Failure::Invalid);
    };
    let mut uri = String::from(prefix);
    for ch in rest.chars() {
        // Explorer parses comma and equals as field separators and requires literal Unicode in file URLs.
        if !ch.is_ascii() || ch.is_ascii_alphanumeric() || "-._~/:".contains(ch) {
            uri.push(ch);
        } else {
            write!(uri, "%{:02X}", u32::from(ch)).expect("writing to a string");
        }
    }
    Ok(uri)
}

#[cfg(any(unix, windows))]
fn launch_failure() -> Failure {
    Failure::Io {
        message: "The Host could not open the requested item".into(),
    }
}

#[cfg(any(unix, windows))]
pub(super) async fn reveal(path: String, stop: CancellationToken) -> Result<()> {
    let checking = stop.clone();
    let directory =
        tokio::task::spawn_blocking(move || super::native::desktop_directory(&path, &checking))
            .await
            .map_err(|_| launch_failure())??;
    if stop.is_cancelled() {
        return Err(Failure::Cancelled);
    }
    launch_native(&directory, Intent::Reveal, &stop).await
}

#[cfg(any(unix, windows))]
pub(super) async fn open_settings(
    file: std::sync::Arc<dyn rsi_settings_protocol::SettingsFile>,
    stop: CancellationToken,
) -> Result<()> {
    let checking = stop.clone();
    let path = tokio::task::spawn_blocking(move || {
        if checking.is_cancelled() {
            return Err(Failure::Cancelled);
        }
        file.prepare_document()
            .map(Path::to_owned)
            .map_err(|err| match err {
                rsi_settings_protocol::SettingsError::OutcomeUnknown(_) => Failure::RevealUnknown,
                _ => launch_failure(),
            })
    })
    .await
    .map_err(|_| launch_failure())??;
    if stop.is_cancelled() {
        return Err(Failure::Cancelled);
    }
    launch_native(&path, Intent::Edit, &stop).await
}

#[cfg(any(unix, windows))]
#[derive(Clone, Debug)]
enum AppLaunchKind {
    FileManager,
    Direct {
        program: PathBuf,
        pre_args: &'static [&'static str],
        directory_only: bool,
    },
    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    MacOpenApp {
        app_name: &'static str,
        directory_only: bool,
    },
}

#[cfg(any(unix, windows))]
#[derive(Clone, Debug)]
struct DiscoveredApp {
    public: LocalApp,
    kind: AppLaunchKind,
}

#[cfg(any(unix, windows))]
fn find_in_path(names: &[&str]) -> Option<PathBuf> {
    let path_var = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path_var) {
        for name in names {
            let candidate = dir.join(name);
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    None
}

#[cfg(any(unix, windows))]
fn first_existing_file(candidates: &[PathBuf]) -> Option<PathBuf> {
    candidates.iter().find(|path| path.is_file()).cloned()
}

#[cfg(windows)]
fn discover_apps() -> Vec<DiscoveredApp> {
    let mut apps = Vec::new();
    if let Some(root) = std::env::var_os("SystemRoot").map(PathBuf::from)
        && root.join("explorer.exe").is_file()
    {
        apps.push(DiscoveredApp {
            public: LocalApp {
                id: "file-manager".into(),
                label: "Explorer".into(),
                category: LocalAppCategory::FileManager,
            },
            kind: AppLaunchKind::FileManager,
        });
    }
    let local_app = std::env::var_os("LOCALAPPDATA").map(PathBuf::from);
    let program_files = std::env::var_os("ProgramFiles").map(PathBuf::from);
    let program_files_x86 = std::env::var_os("ProgramFiles(x86)").map(PathBuf::from);
    let win_candidates = |relatives: &[&str]| -> Vec<PathBuf> {
        let mut out = Vec::new();
        for base in [&local_app, &program_files, &program_files_x86]
            .into_iter()
            .flatten()
        {
            for rel in relatives {
                out.push(base.join(rel));
            }
        }
        out
    };
    for (id, label, relatives, path_bins) in [
        (
            "vscode",
            "VS Code",
            &[
                "Programs/Microsoft VS Code/Code.exe",
                "Microsoft VS Code/Code.exe",
            ][..],
            &["Code.exe"][..],
        ),
        (
            "vscode-insiders",
            "VS Code Insiders",
            &[
                "Programs/Microsoft VS Code Insiders/Code - Insiders.exe",
                "Microsoft VS Code Insiders/Code - Insiders.exe",
            ][..],
            &["Code - Insiders.exe"][..],
        ),
        (
            "cursor",
            "Cursor",
            &["Programs/cursor/Cursor.exe", "cursor/Cursor.exe"][..],
            &["Cursor.exe"][..],
        ),
        (
            "zed",
            "Zed",
            &["Programs/Zed/Zed.exe", "Zed/Zed.exe"][..],
            &["Zed.exe"][..],
        ),
        (
            "windsurf",
            "Windsurf",
            &["Programs/Windsurf/Windsurf.exe", "Windsurf/Windsurf.exe"][..],
            &["Windsurf.exe"][..],
        ),
        (
            "intellij",
            "IntelliJ IDEA",
            &[
                "Programs/IntelliJ IDEA Ultimate/bin/idea64.exe",
                "Programs/IntelliJ IDEA Community Edition/bin/idea64.exe",
            ][..],
            &["idea64.exe"][..],
        ),
        (
            "rustrover",
            "RustRover",
            &["Programs/RustRover/bin/rustrover64.exe"][..],
            &["rustrover64.exe"][..],
        ),
        (
            "webstorm",
            "WebStorm",
            &["Programs/WebStorm/bin/webstorm64.exe"][..],
            &["webstorm64.exe"][..],
        ),
        (
            "pycharm",
            "PyCharm",
            &["Programs/PyCharm/bin/pycharm64.exe"][..],
            &["pycharm64.exe"][..],
        ),
        (
            "goland",
            "GoLand",
            &["Programs/GoLand/bin/goland64.exe"][..],
            &["goland64.exe"][..],
        ),
    ] {
        let found =
            first_existing_file(&win_candidates(relatives)).or_else(|| find_in_path(path_bins));
        if let Some(program) = found {
            apps.push(DiscoveredApp {
                public: LocalApp {
                    id: id.into(),
                    label: label.into(),
                    category: LocalAppCategory::Editor,
                },
                kind: AppLaunchKind::Direct {
                    program,
                    pre_args: &[],
                    directory_only: false,
                },
            });
        }
    }
    if let Some(wt) = local_app
        .as_ref()
        .map(|base| base.join("Microsoft/WindowsApps/wt.exe"))
        .filter(|path| path.is_file())
        .or_else(|| find_in_path(&["wt.exe"]))
    {
        apps.push(DiscoveredApp {
            public: LocalApp {
                id: "windows-terminal".into(),
                label: "Windows Terminal".into(),
                category: LocalAppCategory::Terminal,
            },
            kind: AppLaunchKind::Direct {
                program: wt,
                pre_args: &["-d"],
                directory_only: true,
            },
        });
    }
    if let Some(root) = std::env::var_os("SystemRoot").map(PathBuf::from) {
        let ps = root.join("System32/WindowsPowerShell/v1.0/powershell.exe");
        if ps.is_file() {
            apps.push(DiscoveredApp {
                public: LocalApp {
                    id: "powershell".into(),
                    label: "PowerShell".into(),
                    category: LocalAppCategory::Terminal,
                },
                kind: AppLaunchKind::Direct {
                    program: ps,
                    pre_args: &["-NoExit", "-WorkingDirectory"],
                    directory_only: true,
                },
            });
        }
    }
    apps
}

#[cfg(target_os = "macos")]
fn discover_apps() -> Vec<DiscoveredApp> {
    let mut apps = vec![DiscoveredApp {
        public: LocalApp {
            id: "file-manager".into(),
            label: "Finder".into(),
            category: LocalAppCategory::FileManager,
        },
        kind: AppLaunchKind::FileManager,
    }];
    let home_apps = std::env::var_os("HOME").map(|h| PathBuf::from(h).join("Applications"));
    let has_bundle = |bundle: &str| {
        Path::new("/Applications").join(bundle).is_dir()
            || Path::new("/System/Applications").join(bundle).is_dir()
            || home_apps
                .as_ref()
                .is_some_and(|dir| dir.join(bundle).is_dir())
    };
    for (id, label, bundle, app_name, category, directory_only) in [
        (
            "vscode",
            "VS Code",
            "Visual Studio Code.app",
            "Visual Studio Code",
            LocalAppCategory::Editor,
            false,
        ),
        (
            "vscode-insiders",
            "VS Code Insiders",
            "Visual Studio Code - Insiders.app",
            "Visual Studio Code - Insiders",
            LocalAppCategory::Editor,
            false,
        ),
        (
            "cursor",
            "Cursor",
            "Cursor.app",
            "Cursor",
            LocalAppCategory::Editor,
            false,
        ),
        (
            "zed",
            "Zed",
            "Zed.app",
            "Zed",
            LocalAppCategory::Editor,
            false,
        ),
        (
            "windsurf",
            "Windsurf",
            "Windsurf.app",
            "Windsurf",
            LocalAppCategory::Editor,
            false,
        ),
        (
            "intellij",
            "IntelliJ IDEA",
            "IntelliJ IDEA.app",
            "IntelliJ IDEA",
            LocalAppCategory::Editor,
            false,
        ),
        (
            "rustrover",
            "RustRover",
            "RustRover.app",
            "RustRover",
            LocalAppCategory::Editor,
            false,
        ),
        (
            "webstorm",
            "WebStorm",
            "WebStorm.app",
            "WebStorm",
            LocalAppCategory::Editor,
            false,
        ),
        (
            "pycharm",
            "PyCharm",
            "PyCharm.app",
            "PyCharm",
            LocalAppCategory::Editor,
            false,
        ),
        (
            "goland",
            "GoLand",
            "GoLand.app",
            "GoLand",
            LocalAppCategory::Editor,
            false,
        ),
        (
            "terminal",
            "Terminal",
            "Utilities/Terminal.app",
            "Terminal",
            LocalAppCategory::Terminal,
            true,
        ),
        (
            "iterm",
            "iTerm2",
            "iTerm.app",
            "iTerm",
            LocalAppCategory::Terminal,
            true,
        ),
        (
            "ghostty",
            "Ghostty",
            "Ghostty.app",
            "Ghostty",
            LocalAppCategory::Terminal,
            true,
        ),
        (
            "wezterm",
            "WezTerm",
            "WezTerm.app",
            "WezTerm",
            LocalAppCategory::Terminal,
            true,
        ),
        (
            "kitty",
            "Kitty",
            "kitty.app",
            "kitty",
            LocalAppCategory::Terminal,
            true,
        ),
        (
            "alacritty",
            "Alacritty",
            "Alacritty.app",
            "Alacritty",
            LocalAppCategory::Terminal,
            true,
        ),
    ] {
        if has_bundle(bundle) {
            apps.push(DiscoveredApp {
                public: LocalApp {
                    id: id.into(),
                    label: label.into(),
                    category,
                },
                kind: AppLaunchKind::MacOpenApp {
                    app_name,
                    directory_only,
                },
            });
        }
    }
    apps
}

#[cfg(all(unix, not(target_os = "macos")))]
fn discover_apps() -> Vec<DiscoveredApp> {
    let mut apps = Vec::new();
    if wsl() || find_in_path(&["xdg-open"]).is_some() {
        apps.push(DiscoveredApp {
            public: LocalApp {
                id: "file-manager".into(),
                label: if wsl() { "Explorer" } else { "File Manager" }.into(),
                category: LocalAppCategory::FileManager,
            },
            kind: AppLaunchKind::FileManager,
        });
    }
    for (id, label, bins, fixed) in [
        (
            "vscode",
            "VS Code",
            &["code"][..],
            &["/usr/bin/code", "/usr/share/code/code", "/snap/bin/code"][..],
        ),
        (
            "vscode-insiders",
            "VS Code Insiders",
            &["code-insiders"][..],
            &["/usr/bin/code-insiders"][..],
        ),
        (
            "cursor",
            "Cursor",
            &["cursor"][..],
            &["/usr/bin/cursor"][..],
        ),
        (
            "zed",
            "Zed",
            &["zed", "zeditor"][..],
            &["/usr/bin/zed", "/usr/bin/zeditor"][..],
        ),
        (
            "windsurf",
            "Windsurf",
            &["windsurf"][..],
            &["/usr/bin/windsurf"][..],
        ),
        ("intellij", "IntelliJ IDEA", &["idea"][..], &[]),
        ("rustrover", "RustRover", &["rustrover"][..], &[]),
        ("webstorm", "WebStorm", &["webstorm"][..], &[]),
        ("pycharm", "PyCharm", &["pycharm"][..], &[]),
        ("goland", "GoLand", &["goland"][..], &[]),
    ] {
        let fixed_paths: Vec<PathBuf> = fixed.iter().map(PathBuf::from).collect();
        if let Some(program) = find_in_path(bins).or_else(|| first_existing_file(&fixed_paths)) {
            apps.push(DiscoveredApp {
                public: LocalApp {
                    id: id.into(),
                    label: label.into(),
                    category: LocalAppCategory::Editor,
                },
                kind: AppLaunchKind::Direct {
                    program,
                    pre_args: &[],
                    directory_only: false,
                },
            });
        }
    }
    for (id, label, bin, pre_args) in [
        (
            "ghostty",
            "Ghostty",
            "ghostty",
            &["--working-directory"][..],
        ),
        ("wezterm", "WezTerm", "wezterm", &["start", "--cwd"][..]),
        ("kitty", "Kitty", "kitty", &["--directory"][..]),
        (
            "alacritty",
            "Alacritty",
            "alacritty",
            &["--working-directory"][..],
        ),
        (
            "gnome-terminal",
            "GNOME Terminal",
            "gnome-terminal",
            &["--working-directory"][..],
        ),
        ("konsole", "Konsole", "konsole", &["--workdir"][..]),
        (
            "xfce4-terminal",
            "XFCE Terminal",
            "xfce4-terminal",
            &["--working-directory"][..],
        ),
    ] {
        if let Some(program) = find_in_path(&[bin]) {
            apps.push(DiscoveredApp {
                public: LocalApp {
                    id: id.into(),
                    label: label.into(),
                    category: LocalAppCategory::Terminal,
                },
                kind: AppLaunchKind::Direct {
                    program,
                    pre_args,
                    directory_only: true,
                },
            });
        }
    }
    apps
}

#[cfg(any(unix, windows))]
fn cached_apps() -> &'static [DiscoveredApp] {
    static CATALOG: OnceLock<Vec<DiscoveredApp>> = OnceLock::new();
    CATALOG.get_or_init(discover_apps)
}

#[cfg(any(unix, windows))]
pub(super) fn apps() -> Vec<&'static LocalApp> {
    cached_apps().iter().map(|entry| &entry.public).collect()
}

#[cfg(not(any(unix, windows)))]
pub(super) fn apps() -> Vec<&'static rsi_directory_picker_api::LocalApp> {
    Vec::new()
}

#[cfg(any(unix, windows))]
fn build_direct_argv(
    kind: &AppLaunchKind,
    target: &Path,
    is_dir: bool,
) -> Option<(PathBuf, Vec<OsString>)> {
    let effective = if is_dir {
        target
    } else {
        target.parent().unwrap_or(target)
    };
    match kind {
        AppLaunchKind::FileManager => None,
        AppLaunchKind::Direct {
            program,
            pre_args,
            directory_only,
        } => {
            let mut args: Vec<OsString> = pre_args.iter().map(OsString::from).collect();
            args.push(
                if *directory_only { effective } else { target }
                    .as_os_str()
                    .to_owned(),
            );
            Some((program.clone(), args))
        }
        AppLaunchKind::MacOpenApp {
            app_name,
            directory_only,
        } => Some((
            PathBuf::from("/usr/bin/open"),
            vec![
                OsString::from("-a"),
                OsString::from(app_name),
                if *directory_only { effective } else { target }
                    .as_os_str()
                    .to_owned(),
            ],
        )),
    }
}

#[cfg(any(unix, windows))]
enum Intent {
    Open,
    Reveal,
    Edit,
}

#[cfg(any(unix, windows))]
fn explorer_command(program: &Path, path: &str, intent: Intent) -> Result<Command> {
    let mut launch = command(program);
    if matches!(intent, Intent::Reveal) {
        launch.arg("/select,");
    }
    launch.arg(explorer_uri(path)?);
    Ok(launch)
}

#[cfg(any(unix, windows))]
async fn launch_native(target: &Path, intent: Intent, stop: &CancellationToken) -> Result<()> {
    let explorer = cfg!(windows) || wsl();
    let mut launch = if explorer {
        let (program, path) = if cfg!(windows) {
            let root = std::env::var_os("SystemRoot").ok_or(Failure::DesktopUnavailable)?;
            (
                Path::new(&root).join("explorer.exe"),
                target.to_str().ok_or(Failure::Invalid)?.to_owned(),
            )
        } else {
            let mut translate = command("wslpath");
            translate.arg("-w").arg(target).stdout(Stdio::piped());
            let translated = tokio::select! {biased;
                () = stop.cancelled() => return Err(Failure::Cancelled),
                output = translate.output() => output.map_err(|_| launch_failure())?,
            };
            if !translated.status.success() {
                return Err(launch_failure());
            }
            let path = std::str::from_utf8(&translated.stdout).map_err(|_| Failure::Invalid)?;
            (
                "explorer.exe".into(),
                path.trim_end_matches(['\r', '\n']).to_owned(),
            )
        };
        explorer_command(&program, &path, intent)?
    } else if cfg!(target_os = "macos") {
        let mut cmd = command("/usr/bin/open");
        match intent {
            Intent::Open => &mut cmd,
            Intent::Reveal => cmd.arg("-R"),
            Intent::Edit => cmd.arg("-t"),
        }
        .arg(target);
        cmd
    } else {
        let mut cmd = command("xdg-open");
        cmd.arg(match intent {
            Intent::Reveal => target.parent().unwrap_or(target),
            _ => target,
        });
        cmd
    };
    let status = tokio::select! {biased;
        () = stop.cancelled() => return Err(Failure::Cancelled),
        status = launch.status() => status.map_err(|_| launch_failure())?,
    };
    if status.success() || (explorer && status.code() == Some(1)) {
        Ok(())
    } else {
        Err(launch_failure())
    }
}

#[cfg(any(unix, windows))]
pub(super) async fn open_app(request: OpenAppRequest, stop: CancellationToken) -> Result<()> {
    let OpenAppRequest { app_id, path } = request;
    let checking = stop.clone();
    let (entry, target, is_dir) = tokio::task::spawn_blocking(move || {
        let entry = cached_apps()
            .iter()
            .find(|entry| entry.public.id == app_id)
            .ok_or(Failure::DesktopUnavailable)?;
        let (target, is_dir) = super::native::desktop_target(&path, &checking)?;
        Ok::<_, Failure>((entry, target, is_dir))
    })
    .await
    .map_err(|_| launch_failure())??;
    if stop.is_cancelled() {
        return Err(Failure::Cancelled);
    }
    if matches!(entry.kind, AppLaunchKind::FileManager) {
        return launch_native(
            &target,
            if is_dir { Intent::Open } else { Intent::Reveal },
            &stop,
        )
        .await;
    }
    let Some((program, args)) = build_direct_argv(&entry.kind, &target, is_dir) else {
        return Err(Failure::DesktopUnavailable);
    };
    let mut cmd = detached_command(&program);
    cmd.args(&args);
    let mut child = match cmd.spawn() {
        Ok(child) => child,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            // Self-heal once if the cached binary path was moved or upgraded.
            let refreshed = discover_apps()
                .into_iter()
                .find(|candidate| candidate.public.id == entry.public.id)
                .and_then(|candidate| build_direct_argv(&candidate.kind, &target, is_dir));
            let Some((new_program, new_args)) = refreshed else {
                return Err(Failure::DesktopUnavailable);
            };
            if new_program == program {
                return Err(Failure::DesktopUnavailable);
            }
            let mut retry = detached_command(&new_program);
            retry.args(&new_args);
            retry.spawn().map_err(|_| Failure::DesktopUnavailable)?
        }
        Err(_) => {
            return Err(Failure::Io {
                message: "The selected local application could not be launched".into(),
            });
        }
    };
    tokio::select! {biased;
        () = stop.cancelled() => Err(Failure::Cancelled),
        status = child.wait() => match status {
            Ok(code) if code.success() => Ok(()),
            _ => Err(Failure::Io {
                message: "The selected local application exited before opening the target".into(),
            }),
        },
        () = tokio::time::sleep(Duration::from_millis(150)) => Ok(()),
    }
}

#[cfg(all(test, any(unix, windows)))]
mod tests {
    use super::*;
    #[cfg(target_os = "linux")]
    #[test]
    fn wsl_services_without_shell_variables_use_the_windows_desktop() {
        assert!(wsl_kernel("6.6.87.2-microsoft-standard-WSL2\n"));
        assert!(wsl_kernel("4.4.0-19041-Microsoft"));
        assert!(!wsl_kernel("6.8.0-51-generic"));
    }
    #[test]
    fn explorer_receives_one_encoded_shell_item_including_wsl_and_unicode() {
        assert_eq!(
            explorer_uri(r"C:\work\资料,a=b #100%").unwrap(),
            "file:///C:/work/资料%2Ca%3Db%20%23100%25"
        );
        assert_eq!(
            explorer_uri(r"\\wsl.localhost\Ubuntu\home\my files").unwrap(),
            "file://wsl.localhost/Ubuntu/home/my%20files"
        );
        assert!(explorer_uri("relative").is_err());
    }
    #[test]
    fn explorer_selects_only_for_reveal() {
        for (path, uri) in [
            (r"C:\work\中, a=b", "file:///C:/work/中%2C%20a%3Db"),
            (
                r"\\wsl.localhost\Ubuntu\work\a,b",
                "file://wsl.localhost/Ubuntu/work/a%2Cb",
            ),
        ] {
            let program = Path::new("explorer.exe");
            for intent in [Intent::Open, Intent::Edit] {
                let open = explorer_command(program, path, intent).unwrap();
                assert!(open.as_std().get_args().eq([OsStr::new(uri)]));
            }
            let reveal = explorer_command(program, path, Intent::Reveal).unwrap();
            assert!(
                reveal
                    .as_std()
                    .get_args()
                    .eq([OsStr::new("/select,"), OsStr::new(uri)])
            );
        }
    }
    #[test]
    fn structured_argv_preserves_spaces_quotes_metacharacters_and_unicode() {
        let tricky = PathBuf::from(r"/tmp/dir with 'quotes' & $(evil); `id` 资料/file.txt");
        let editor = AppLaunchKind::Direct {
            program: PathBuf::from("/usr/bin/code"),
            pre_args: &[],
            directory_only: false,
        };
        let (program, args) = build_direct_argv(&editor, &tricky, false).unwrap();
        assert_eq!(program, PathBuf::from("/usr/bin/code"));
        assert_eq!(args, vec![tricky.as_os_str().to_owned()]);

        let terminal = AppLaunchKind::Direct {
            program: PathBuf::from("/usr/bin/alacritty"),
            pre_args: &["--working-directory"],
            directory_only: true,
        };
        let (term_bin, term_args) = build_direct_argv(&terminal, &tricky, false).unwrap();
        assert_eq!(term_bin, PathBuf::from("/usr/bin/alacritty"));
        assert_eq!(
            term_args,
            vec![
                OsString::from("--working-directory"),
                tricky.parent().unwrap().as_os_str().to_owned(),
            ]
        );
    }
    #[test]
    fn desktop_target_accepts_existing_file_and_dir_and_rejects_missing_path() {
        let root = tempfile::tempdir().unwrap();
        let file = root.path().join("sample.txt");
        std::fs::write(&file, b"ok").unwrap();
        let stop = CancellationToken::new();
        let (dir_path, is_dir) =
            super::super::native::desktop_target(root.path().to_str().unwrap(), &stop).unwrap();
        assert!(is_dir);
        assert!(dir_path.is_dir());
        let (file_path, is_dir) =
            super::super::native::desktop_target(file.to_str().unwrap(), &stop).unwrap();
        assert!(!is_dir);
        assert!(file_path.is_file());
        let missing = root.path().join("does-not-exist");
        assert!(super::super::native::desktop_target(missing.to_str().unwrap(), &stop).is_err());
    }
}
