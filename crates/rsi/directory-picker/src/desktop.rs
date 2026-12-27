#[cfg(any(unix, windows))]
use rsi_directory_picker_api::{
    AppIcon, Failure, LocalApp, LocalAppCategory, OpenAppRequest, Result,
};
#[cfg(any(unix, windows))]
use std::{
    ffi::OsStr,
    path::{Path, PathBuf},
    process::Stdio,
    sync::{Arc, Mutex, OnceLock},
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
    let (prefix, rest) = match path.as_bytes() {
        [b'/' | b'\\', b'/' | b'\\', ..] => ("file://", &path[2..]),
        [drive, b':', b'/' | b'\\', ..] if drive.is_ascii_alphabetic() => ("file:///", path),
        _ => return Err(Failure::Invalid),
    };
    let mut uri = String::with_capacity(prefix.len() + rest.len());
    uri.push_str(prefix);
    for ch in rest.chars() {
        // Explorer parses comma and equals as field separators and requires literal Unicode in file URLs.
        if ch == '\\' {
            uri.push('/');
        } else if !ch.is_ascii() || ch.is_ascii_alphanumeric() || "-._~/:".contains(ch) {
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
    launch_native(&path, Intent::Edit, &stop).await
}

#[cfg(any(unix, windows))]
#[derive(Clone, Debug)]
enum AppLaunchKind {
    FileManager,
    SystemDefault,
    Direct {
        program: PathBuf,
        pre_args: &'static [&'static str],
        directory_only: bool,
    },
}

#[cfg(any(unix, windows))]
#[derive(Clone, Debug, serde::Serialize)]
#[serde(transparent)]
pub(super) struct DiscoveredApp {
    public: LocalApp,
    #[serde(skip)]
    kind: AppLaunchKind,
    #[serde(skip)]
    icon: OnceLock<Option<Arc<AppIcon>>>,
}

#[cfg(any(unix, windows))]
fn native_targets(manager: &str) -> [DiscoveredApp; 2] {
    [
        DiscoveredApp {
            public: LocalApp {
                id: "file-manager".into(),
                label: manager.into(),
                category: LocalAppCategory::FileManager,
                has_icon: has_platform_icon("file-manager"),
            },
            icon: OnceLock::new(),
            kind: AppLaunchKind::FileManager,
        },
        DiscoveredApp {
            public: LocalApp {
                id: "system-default".into(),
                label: "Default App".into(),
                category: LocalAppCategory::SystemDefault,
                has_icon: false,
            },
            icon: OnceLock::new(),
            kind: AppLaunchKind::SystemDefault,
        },
    ]
}

#[cfg(any(windows, all(unix, not(target_os = "macos"))))]
mod programs;
#[cfg(any(windows, all(unix, not(target_os = "macos"))))]
use programs::discover_apps;

#[cfg(target_os = "macos")]
fn discover_apps(only: Option<&str>) -> Vec<DiscoveredApp> {
    let mut apps = Vec::new();
    if only.is_none() {
        apps.extend(native_targets("Finder"));
    }
    let home_apps = std::env::var_os("HOME").map(|h| PathBuf::from(h).join("Applications"));
    let has_bundle = |bundle: &str| {
        Path::new("/Applications").join(bundle).is_dir()
            || Path::new("/System/Applications").join(bundle).is_dir()
            || home_apps
                .as_ref()
                .is_some_and(|dir| dir.join(bundle).is_dir())
    };
    for (id, label, bundle, pre_args, category) in [
        (
            "vscode",
            "VS Code",
            "Visual Studio Code.app",
            &["-a", "Visual Studio Code"],
            LocalAppCategory::Editor,
        ),
        (
            "vscode-insiders",
            "VS Code Insiders",
            "Visual Studio Code - Insiders.app",
            &["-a", "Visual Studio Code - Insiders"],
            LocalAppCategory::Editor,
        ),
        (
            "cursor",
            "Cursor",
            "Cursor.app",
            &["-a", "Cursor"],
            LocalAppCategory::Editor,
        ),
        (
            "zed",
            "Zed",
            "Zed.app",
            &["-a", "Zed"],
            LocalAppCategory::Editor,
        ),
        (
            "windsurf",
            "Windsurf",
            "Windsurf.app",
            &["-a", "Windsurf"],
            LocalAppCategory::Editor,
        ),
        (
            "intellij",
            "IntelliJ IDEA",
            "IntelliJ IDEA.app",
            &["-a", "IntelliJ IDEA"],
            LocalAppCategory::Editor,
        ),
        (
            "rustrover",
            "RustRover",
            "RustRover.app",
            &["-a", "RustRover"],
            LocalAppCategory::Editor,
        ),
        (
            "webstorm",
            "WebStorm",
            "WebStorm.app",
            &["-a", "WebStorm"],
            LocalAppCategory::Editor,
        ),
        (
            "pycharm",
            "PyCharm",
            "PyCharm.app",
            &["-a", "PyCharm"],
            LocalAppCategory::Editor,
        ),
        (
            "goland",
            "GoLand",
            "GoLand.app",
            &["-a", "GoLand"],
            LocalAppCategory::Editor,
        ),
        (
            "terminal",
            "Terminal",
            "Utilities/Terminal.app",
            &["-a", "Terminal"],
            LocalAppCategory::Terminal,
        ),
        (
            "iterm",
            "iTerm2",
            "iTerm.app",
            &["-a", "iTerm"],
            LocalAppCategory::Terminal,
        ),
        (
            "ghostty",
            "Ghostty",
            "Ghostty.app",
            &["-a", "Ghostty"],
            LocalAppCategory::Terminal,
        ),
        (
            "wezterm",
            "WezTerm",
            "WezTerm.app",
            &["-a", "WezTerm"],
            LocalAppCategory::Terminal,
        ),
        (
            "kitty",
            "Kitty",
            "kitty.app",
            &["-a", "kitty"],
            LocalAppCategory::Terminal,
        ),
        (
            "alacritty",
            "Alacritty",
            "Alacritty.app",
            &["-a", "Alacritty"],
            LocalAppCategory::Terminal,
        ),
    ] {
        if only.is_none_or(|wanted| wanted == id) && has_bundle(bundle) {
            apps.push(DiscoveredApp {
                public: LocalApp {
                    id: id.into(),
                    label: label.into(),
                    category,
                    has_icon: false,
                },
                icon: OnceLock::new(),
                kind: AppLaunchKind::Direct {
                    program: PathBuf::from("/usr/bin/open"),
                    pre_args,
                    directory_only: category == LocalAppCategory::Terminal,
                },
            });
        }
    }
    apps
}

#[cfg(any(unix, windows))]
pub(super) type Apps = Arc<Vec<DiscoveredApp>>;

#[cfg(any(unix, windows))]
#[derive(Debug, Default)]
pub(super) struct Catalog {
    apps: OnceLock<Mutex<Apps>>,
}

#[cfg(any(unix, windows))]
impl Catalog {
    fn entries(&self) -> std::sync::MutexGuard<'_, Apps> {
        self.apps
            .get_or_init(|| Mutex::new(Arc::new(discover_apps(None))))
            .lock()
            .expect("local app catalog poisoned")
    }

    fn snapshot(&self) -> Apps {
        self.entries().clone()
    }

    pub(super) async fn list(
        self: &Arc<Self>,
        work: &super::Work,
    ) -> rsi_api_protocol::Result<Result<Apps>> {
        if self.apps.get().is_some() {
            return Ok(Ok(self.snapshot()));
        }
        let catalog = self.clone();
        work.run((), false, move |_| Ok(catalog.snapshot())).await
    }

    pub(super) async fn icon(
        self: &Arc<Self>,
        work: &super::Work,
        app_id: String,
    ) -> rsi_api_protocol::Result<Result<Option<Arc<AppIcon>>>> {
        if let Err(failure) = rsi_directory_picker_api::validate_app_id(&app_id) {
            return Ok(Err(failure));
        }
        let apps = match self.list(work).await? {
            Ok(apps) => apps,
            Err(failure) => return Ok(Err(failure)),
        };
        let Some(index) = apps
            .iter()
            .position(|entry| entry.public.has_icon && entry.public.id == app_id)
        else {
            return Ok(Ok(None));
        };
        if let Some(icon) = apps[index].icon.get() {
            return Ok(Ok(icon.clone()));
        }
        work.run((), false, move |_| {
            let app = &apps[index];
            let icon = app
                .icon
                .get_or_init(|| load_platform_icon(&app.public.id).map(Arc::new));
            Ok(icon.clone())
        })
        .await
    }

    fn refresh(&self, id: &str, missing: &OsStr) -> Result<Apps> {
        // Discovery may touch network-mounted directories. Never serialize readers behind it.
        let replacement = discover_apps(Some(id)).pop();
        let mut apps = self.entries();
        let index = apps
            .iter()
            .position(|app| app.public.id == id)
            .ok_or(Failure::DesktopUnavailable)?;
        if apps[index].kind.program() != Some(missing) {
            return Ok(apps.clone());
        }
        if let Some(fresh) = replacement {
            if fresh.kind.program() == Some(missing) {
                return Err(Failure::DesktopUnavailable);
            }
            Arc::make_mut(&mut apps)[index] = fresh;
            Ok(apps.clone())
        } else {
            Arc::make_mut(&mut apps).remove(index);
            Err(Failure::DesktopUnavailable)
        }
    }
}

#[cfg(any(unix, windows))]
impl AppLaunchKind {
    fn program(&self) -> Option<&OsStr> {
        match self {
            Self::FileManager | Self::SystemDefault => None,
            Self::Direct { program, .. } => Some(program.as_os_str()),
        }
    }
    fn command(&self, target: &Path, is_dir: bool) -> Option<Command> {
        let Self::Direct {
            program,
            pre_args,
            directory_only,
        } = self
        else {
            return None;
        };
        let mut cmd = detached_command(program);
        cmd.args(*pre_args).arg(if *directory_only && !is_dir {
            target.parent().unwrap_or(target)
        } else {
            target
        });
        Some(cmd)
    }
}

#[cfg(any(unix, windows))]
#[derive(Clone, Copy)]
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
    if stop.is_cancelled() {
        return Err(Failure::Cancelled);
    }
    let explorer = cfg!(windows) || wsl();
    let mut launch = if cfg!(windows) {
        let root = std::env::var_os("SystemRoot").ok_or(Failure::DesktopUnavailable)?;
        explorer_command(
            &Path::new(&root).join("explorer.exe"),
            target.to_str().ok_or(Failure::Invalid)?,
            intent,
        )?
    } else if explorer {
        let mut translate = command("wslpath");
        translate.arg("-w").arg(target).stdout(Stdio::piped());
        let translated = tokio::select! {biased;
            () = stop.cancelled() => return Err(Failure::Cancelled),
            output = translate.output() => output.map_err(|_| launch_failure())?,
        };
        if !translated.status.success() {
            return Err(launch_failure());
        }
        rsi_counters::observe!(Encoding);
        let path = std::str::from_utf8(&translated.stdout).map_err(|_| Failure::Invalid)?;
        explorer_command(
            Path::new("explorer.exe"),
            path.trim_end_matches(['\r', '\n']),
            intent,
        )?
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
#[allow(clippy::large_enum_variant)] // One worker reply. Boxing the Windows child adds a heap allocation to every direct launch.
enum Launch {
    Native(PathBuf, Intent),
    Started(tokio::process::Child),
}

#[cfg(any(unix, windows))]
impl Catalog {
    fn launch(&self, request: OpenAppRequest, stop: &CancellationToken) -> Result<Launch> {
        let OpenAppRequest { app_id, path } = request;
        let apps = self.snapshot();
        let entry = apps
            .iter()
            .find(|entry| entry.public.id == app_id)
            .ok_or(Failure::DesktopUnavailable)?;
        let (target, is_dir) = super::native::desktop_target(&path, stop)?;
        let Some(mut cmd) = entry.kind.command(&target, is_dir) else {
            return Ok(Launch::Native(
                target,
                if !is_dir && matches!(entry.kind, AppLaunchKind::FileManager) {
                    Intent::Reveal
                } else {
                    Intent::Open
                },
            ));
        };
        drop(apps);
        if stop.is_cancelled() {
            return Err(Failure::Cancelled);
        }
        let child = match cmd.spawn() {
            Ok(child) => child,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                let apps = self.refresh(&app_id, cmd.as_std().get_program())?;
                let mut retry = apps
                    .iter()
                    .find(|entry| entry.public.id == app_id)
                    .and_then(|entry| entry.kind.command(&target, is_dir))
                    .ok_or(Failure::DesktopUnavailable)?;
                if stop.is_cancelled() {
                    return Err(Failure::Cancelled);
                }
                retry.spawn().map_err(|_| Failure::DesktopUnavailable)?
            }
            Err(_) => return Err(launch_failure()),
        };
        Ok(Launch::Started(child))
    }
}

#[cfg(any(unix, windows))]
pub(super) async fn open_app(
    catalog: Arc<Catalog>,
    request: OpenAppRequest,
    stop: CancellationToken,
) -> Result<()> {
    let checking = stop.clone();
    let launch = tokio::task::spawn_blocking(move || catalog.launch(request, &checking))
        .await
        .map_err(|_| launch_failure())??;
    let mut child = match launch {
        Launch::Native(target, intent) => return launch_native(&target, intent, &stop).await,
        Launch::Started(child) => child,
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

#[cfg(any(all(unix, not(target_os = "macos")), test))]
const MAX_ICON_RAW_BYTES: usize = 128 * 1024;

#[cfg(any(all(unix, not(target_os = "macos")), test))]
fn read_artwork(path: &Path) -> Option<Vec<u8>> {
    use std::io::Read as _;
    #[cfg(target_os = "linux")]
    let file = {
        use rustix::fs::{Mode, OFlags, open};
        // An XDG entry can name a FIFO. Avoid parking a picker worker on open.
        std::fs::File::from(
            open(
                path,
                OFlags::RDONLY | OFlags::CLOEXEC | OFlags::NONBLOCK,
                Mode::empty(),
            )
            .ok()?,
        )
    };
    #[cfg(not(target_os = "linux"))]
    let file = std::fs::File::open(path).ok()?;
    let meta = file.metadata().ok()?;
    if !meta.is_file() || meta.len() == 0 || meta.len() > MAX_ICON_RAW_BYTES as u64 {
        return None;
    }
    let mut bytes = Vec::with_capacity(usize::try_from(meta.len()).ok()?);
    file.take(MAX_ICON_RAW_BYTES as u64 + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    (bytes.len() <= MAX_ICON_RAW_BYTES).then_some(bytes)
}

#[cfg(any(all(unix, not(target_os = "macos")), test))]
fn decode_icon_file(path: &Path) -> Option<AppIcon> {
    use base64::{Engine as _, engine::general_purpose::STANDARD};
    let bytes = read_artwork(path)?;
    let content_type = if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        "image/png"
    } else if std::str::from_utf8(&bytes).is_ok_and(|text| {
        let trimmed = text.trim_start();
        trimmed.starts_with("<svg") || (trimmed.starts_with("<?xml") && trimmed.contains("<svg"))
    }) {
        "image/svg+xml"
    } else {
        return None;
    };
    Some(AppIcon {
        content_type: content_type.into(),
        data_base64: STANDARD.encode(&bytes),
    })
}

#[cfg(all(unix, not(target_os = "macos")))]
fn linux_desktop_ids(app_id: &str) -> &'static [&'static str] {
    match app_id {
        "vscode" => &["code.desktop", "visual-studio-code.desktop"],
        "vscode-insiders" => &["code-insiders.desktop"],
        "cursor" => &["cursor.desktop"],
        "zed" => &["dev.zed.Zed.desktop", "zed.desktop"],
        "windsurf" => &["windsurf.desktop"],
        "intellij" => &["jetbrains-idea.desktop", "jetbrains-idea-ce.desktop"],
        "rustrover" => &["jetbrains-rustrover.desktop"],
        "webstorm" => &["jetbrains-webstorm.desktop"],
        "pycharm" => &["jetbrains-pycharm.desktop", "jetbrains-pycharm-ce.desktop"],
        "goland" => &["jetbrains-goland.desktop"],
        "ghostty" => &["com.mitchellh.ghostty.desktop", "ghostty.desktop"],
        "wezterm" => &["org.wezfurlong.wezterm.desktop"],
        "kitty" => &["kitty.desktop"],
        "alacritty" => &["Alacritty.desktop"],
        "gnome-terminal" => &["org.gnome.Terminal.desktop"],
        "konsole" => &["org.kde.konsole.desktop"],
        "xfce4-terminal" => &["xfce4-terminal.desktop"],
        "file-manager" => &[
            "org.gnome.Nautilus.desktop",
            "org.kde.dolphin.desktop",
            "thunar.desktop",
            "nemo.desktop",
        ],
        _ => &[],
    }
}

#[cfg(all(unix, not(target_os = "macos")))]
fn xdg_data_dirs() -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    if let Some(home_data) = std::env::var_os("XDG_DATA_HOME").filter(|v| !v.is_empty()) {
        dirs.push(PathBuf::from(home_data));
    } else if let Some(home) = std::env::var_os("HOME").filter(|v| !v.is_empty()) {
        dirs.push(PathBuf::from(home).join(".local/share"));
    }
    if let Some(raw) = std::env::var_os("XDG_DATA_DIRS").filter(|v| !v.is_empty()) {
        dirs.extend(std::env::split_paths(&raw).filter(|dir| !dir.as_os_str().is_empty()));
    } else {
        dirs.push(PathBuf::from("/usr/local/share"));
        dirs.push(PathBuf::from("/usr/share"));
    }
    dirs
}

#[cfg(all(unix, not(target_os = "macos")))]
fn resolve_linux_icon_in_dirs(app_id: &str, data_dirs: &[PathBuf]) -> Option<AppIcon> {
    let desktop_ids = linux_desktop_ids(app_id);
    if desktop_ids.is_empty() {
        return None;
    }
    let mut icon_key = None;
    'outer: for desktop_id in desktop_ids {
        for base in data_dirs {
            let desktop_path = base.join("applications").join(desktop_id);
            let Some(bytes) = read_artwork(&desktop_path) else {
                continue;
            };
            let Ok(text) = std::str::from_utf8(&bytes) else {
                continue;
            };
            let mut in_entry = false;
            for line in text.lines() {
                let trimmed = line.trim();
                if trimmed.starts_with('[') {
                    in_entry = trimmed == "[Desktop Entry]";
                    continue;
                }
                if in_entry && let Some(rest) = trimmed.strip_prefix("Icon=") {
                    let value = rest.trim();
                    if !value.is_empty() {
                        icon_key = Some(value.to_owned());
                        break 'outer;
                    }
                }
            }
        }
    }
    let icon_key = icon_key?;
    let direct = Path::new(&icon_key);
    if direct.is_absolute() {
        return decode_icon_file(direct);
    }
    if icon_key.contains(['/', '\\', '\0']) || matches!(icon_key.as_str(), "." | "..") {
        return None;
    }
    let subdirs = [
        "icons/hicolor/scalable/apps",
        "icons/hicolor/128x128/apps",
        "icons/hicolor/64x64/apps",
        "icons/hicolor/48x48/apps",
        "icons/hicolor/32x32/apps",
        "pixmaps",
    ];
    for base in data_dirs {
        for sub in subdirs {
            let dir = base.join(sub);
            for ext in ["svg", "png"] {
                let candidate = dir.join(format!("{icon_key}.{ext}"));
                if let Some(icon) = decode_icon_file(&candidate) {
                    return Some(icon);
                }
            }
            if let Some(icon) = decode_icon_file(&dir.join(&icon_key)) {
                return Some(icon);
            }
        }
    }
    None
}

#[cfg(any(unix, windows))]
pub(super) fn has_platform_icon(app_id: &str) -> bool {
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let desktop_ids = linux_desktop_ids(app_id);
        if desktop_ids.is_empty() {
            return false;
        }
        let dirs = xdg_data_dirs();
        desktop_ids.iter().any(|id| {
            dirs.iter()
                .any(|base| base.join("applications").join(id).is_file())
        })
    }
    #[cfg(not(all(unix, not(target_os = "macos"))))]
    {
        let _ = app_id;
        false
    }
}

#[cfg(any(unix, windows))]
fn load_platform_icon(app_id: &str) -> Option<AppIcon> {
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        resolve_linux_icon_in_dirs(app_id, &xdg_data_dirs())
    }
    #[cfg(not(all(unix, not(target_os = "macos"))))]
    {
        let _ = app_id;
        None
    }
}

#[cfg(all(unix, not(target_os = "macos")))]
fn find_linux_folder_picker() -> Option<(PathBuf, &'static [&'static str])> {
    let path_var = std::env::var_os("PATH")?;
    for (bin, args) in [
        ("zenity", &["--file-selection", "--directory"][..]),
        ("kdialog", &["--getexistingdirectory"][..]),
    ] {
        for dir in std::env::split_paths(&path_var) {
            let candidate = dir.join(bin);
            if candidate.is_file() {
                return Some((candidate, args));
            }
        }
    }
    None
}

pub(super) fn can_pick_native() -> bool {
    if !available() {
        return false;
    }
    #[cfg(windows)]
    {
        true
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        !wsl() && find_linux_folder_picker().is_some()
    }
    #[cfg(target_os = "macos")]
    {
        true
    }
    #[cfg(not(any(unix, windows)))]
    {
        false
    }
}

#[cfg(any(unix, windows))]
pub(super) async fn pick_native(stop: CancellationToken) -> Result<Option<String>> {
    if !can_pick_native() {
        return Err(Failure::DesktopUnavailable);
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    let mut cmd = {
        let Some((program, args)) = find_linux_folder_picker() else {
            return Err(Failure::DesktopUnavailable);
        };
        let mut c = command(program);
        c.args(args).stdout(Stdio::piped());
        c
    };
    #[cfg(windows)]
    let mut cmd = {
        let mut c = command("powershell.exe");
        c.args([
            "-NoProfile",
            "-NonInteractive",
            "-STA",
            "-Command",
            "Add-Type -AssemblyName System.Windows.Forms; $d = New-Object System.Windows.Forms.FolderBrowserDialog; if ($d.ShowDialog() -eq [System.Windows.Forms.DialogResult]::OK) { Write-Output $d.SelectedPath }",
        ])
        .stdout(Stdio::piped());
        c
    };
    #[cfg(target_os = "macos")]
    let mut cmd = {
        let mut c = command("/usr/bin/osascript");
        c.args(["-e", "POSIX path of (choose folder)"])
            .stdout(Stdio::piped());
        c
    };
    let output = tokio::select! {biased;
        () = stop.cancelled() => return Err(Failure::Cancelled),
        out = cmd.output() => out.map_err(|_| Failure::DesktopUnavailable)?,
    };
    if !output.status.success() {
        return Ok(None);
    }
    let raw = std::str::from_utf8(&output.stdout)
        .map_err(|_| Failure::Invalid)?
        .trim_end_matches(['\r', '\n']);
    if raw.is_empty() {
        return Ok(None);
    }
    let selected = raw.to_owned();
    let checking = stop.clone();
    let physical =
        tokio::task::spawn_blocking(move || super::native::desktop_directory(&selected, &checking))
            .await
            .map_err(|_| Failure::DesktopUnavailable)??;
    Ok(Some(physical.to_str().ok_or(Failure::Invalid)?.to_owned()))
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
        assert_eq!(explorer_uri("D:/").unwrap(), "file:///D:/");
        assert_eq!(
            explorer_uri(r"//host/share\a?b").unwrap(),
            "file://host/share/a%3Fb"
        );
        assert!(explorer_uri("relative").is_err());
        assert!(explorer_uri("C:relative").is_err());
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
    #[cfg(all(unix, not(target_os = "macos")))]
    #[tokio::test]
    async fn moving_and_removing_one_editor_updates_only_its_catalog_entry() {
        use std::os::unix::fs::PermissionsExt;
        let Some(root) = std::env::var_os("RSI_TEST_LAUNCHERS") else {
            let root = tempfile::tempdir().unwrap();
            let paths = [root.path().join("first"), root.path().join("second")];
            for dir in &paths {
                std::fs::create_dir(dir).unwrap();
            }
            let status = std::process::Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "desktop::tests::moving_and_removing_one_editor_updates_only_its_catalog_entry",
                ])
                .env("RSI_TEST_LAUNCHERS", root.path())
                .env("XDG_DATA_HOME", root.path())
                .env("XDG_DATA_DIRS", root.path().join("empty"))
                .env("PATH", std::env::join_paths(paths).unwrap())
                .status()
                .unwrap();
            assert!(status.success());
            return;
        };
        let root = PathBuf::from(root);
        let install = |path: &Path| {
            std::fs::write(path, b"#!/bin/sh\nprintf '%s' \"$1\" > \"$0.args\"\n").unwrap();
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700)).unwrap();
        };
        let name = "webstorm";
        let first = root.join("first").join(name);
        let second = root.join("second").join(name);
        install(&first);
        let icons = root.join("applications");
        std::fs::create_dir(&icons).unwrap();
        let artwork = root.join("editor.svg");
        std::fs::write(&artwork, "<svg/>").unwrap();
        let metadata = format!("[Desktop Entry]\nIcon={}\n", artwork.display());
        for editor in [name, "pycharm"] {
            std::fs::write(icons.join(format!("jetbrains-{editor}.desktop")), &metadata).unwrap();
        }
        let catalog = Arc::new(Catalog::default());
        let snapshot = catalog.snapshot();
        assert!(Arc::ptr_eq(&snapshot, &catalog.snapshot()));
        let installed = |apps: &Apps, id: &str| apps.iter().any(|app| app.public.id == id);
        assert!(installed(&snapshot, name));
        assert!(!installed(&snapshot, "pycharm"));
        let work = super::super::Work::new(Duration::from_secs(5));
        let icon = |id: &str| catalog.icon(&work, id.to_owned());
        assert!(icon("pycharm").await.unwrap().unwrap().is_none());
        let original = icon(name).await.unwrap().unwrap().unwrap();
        std::fs::write(&artwork, "<svg><circle/></svg>").unwrap();
        let cached = icon(name).await.unwrap().unwrap().unwrap();
        assert!(Arc::ptr_eq(&original, &cached));
        let document = root.join("my $note,= 文件.txt");
        std::fs::write(&document, []).unwrap();
        let launch = || {
            open_app(
                catalog.clone(),
                OpenAppRequest {
                    app_id: name.into(),
                    path: document.to_str().unwrap().into(),
                },
                CancellationToken::new(),
            )
        };
        std::fs::remove_file(&first).unwrap();
        install(&second);
        install(&root.join("second/pycharm"));
        launch().await.unwrap();
        let refreshed = icon(name).await.unwrap().unwrap().unwrap();
        assert_ne!(refreshed.data_base64, original.data_base64);
        assert_eq!(
            std::fs::read_to_string(second.with_extension("args")).unwrap(),
            document.to_str().unwrap()
        );
        assert!(!installed(&catalog.snapshot(), "pycharm"));
        assert!(
            catalog.snapshot().iter().any(
                |app| matches!(&app.kind,AppLaunchKind::Direct{program,..} if program==&second)
            )
        );
        let previous = catalog.snapshot();
        std::fs::remove_file(&second).unwrap();
        assert!(matches!(launch().await, Err(Failure::DesktopUnavailable)));
        let current = catalog.snapshot();
        assert!(installed(&previous, name) && !installed(&current, name));
        assert!(icon(name).await.unwrap().unwrap().is_none());
        work.close().await;
        assert!(installed(&Catalog::default().snapshot(), "pycharm"));
        let wire = serde_json::to_value(&snapshot).unwrap();
        let decoded: Vec<LocalApp> = serde_json::from_value(wire).unwrap();
        assert!(
            decoded
                .iter()
                .eq(snapshot.iter().map(|entry| &entry.public))
        );
    }
    #[test]
    fn structured_argv_preserves_spaces_quotes_metacharacters_and_unicode() {
        let tricky = PathBuf::from(r"/tmp/dir with 'quotes' & $(evil); `id` 资料/file.txt");
        let editor = AppLaunchKind::Direct {
            program: PathBuf::from("/usr/bin/code"),
            pre_args: &[],
            directory_only: false,
        };
        let cmd = editor.command(&tricky, false).unwrap();
        let cmd = cmd.as_std();
        assert_eq!(cmd.get_program(), OsStr::new("/usr/bin/code"));
        assert!(cmd.get_args().eq([tricky.as_os_str()]));
        let terminal = AppLaunchKind::Direct {
            program: PathBuf::from("/usr/bin/alacritty"),
            pre_args: &["--working-directory"],
            directory_only: true,
        };
        let cmd = terminal.command(&tricky, false).unwrap();
        let cmd = cmd.as_std();
        assert_eq!(cmd.get_program(), OsStr::new("/usr/bin/alacritty"));
        assert!(cmd.get_args().eq([
            OsStr::new("--working-directory"),
            tricky.parent().unwrap().as_os_str()
        ]));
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

    #[test]
    fn base64_and_icon_validation_enforce_format_and_size_bounds() {
        let root = tempfile::tempdir().unwrap();
        let png = root.path().join("ok.png");
        let mut bytes = b"\x89PNG\r\n\x1a\n".to_vec();
        bytes.extend_from_slice(&[0u8; 16]);
        std::fs::write(&png, &bytes).unwrap();
        let decoded = decode_icon_file(&png).unwrap();
        assert_eq!(decoded.content_type, "image/png");
        assert_eq!(decoded.data_base64, "iVBORw0KGgoAAAAAAAAAAAAAAAAAAAAA");
        assert!(decoded.validate().is_ok());

        let svg = root.path().join("ok.svg");
        std::fs::write(&svg, b"<svg xmlns=\"http://www.w3.org/2000/svg\"></svg>").unwrap();
        let decoded_svg = decode_icon_file(&svg).unwrap();
        assert_eq!(decoded_svg.content_type, "image/svg+xml");
        assert!(decoded_svg.validate().is_ok());

        let bad = root.path().join("bad.png");
        std::fs::write(&bad, b"not-an-image").unwrap();
        assert!(decode_icon_file(&bad).is_none());

        let huge = root.path().join("huge.png");
        let mut big = b"\x89PNG\r\n\x1a\n".to_vec();
        big.resize(MAX_ICON_RAW_BYTES + 1, 0);
        std::fs::write(&huge, &big).unwrap();
        assert!(decode_icon_file(&huge).is_none());
    }

    #[cfg(all(unix, not(target_os = "macos")))]
    #[test]
    fn linux_desktop_icon_resolution_reads_xdg_entry() {
        let root = tempfile::tempdir().unwrap();
        let apps_dir = root.path().join("applications");
        let icons_dir = root.path().join("icons/hicolor/scalable/apps");
        std::fs::create_dir_all(&apps_dir).unwrap();
        std::fs::create_dir_all(&icons_dir).unwrap();
        std::fs::write(
            apps_dir.join("code.desktop"),
            "[Desktop Entry]\nName=VS Code\nIcon=vscode-custom\n",
        )
        .unwrap();
        std::fs::write(
            icons_dir.join("vscode-custom.svg"),
            "<svg xmlns=\"http://www.w3.org/2000/svg\"/>",
        )
        .unwrap();
        let resolved = resolve_linux_icon_in_dirs("vscode", &[root.path().to_path_buf()]).unwrap();
        assert_eq!(resolved.content_type, "image/svg+xml");
        assert!(resolve_linux_icon_in_dirs("unknown-app", &[root.path().to_path_buf()]).is_none());
        let entry = apps_dir.join("code.desktop");
        std::fs::OpenOptions::new()
            .append(true)
            .open(entry)
            .unwrap()
            .set_len(MAX_ICON_RAW_BYTES as u64 + 1)
            .unwrap();
        assert!(resolve_linux_icon_in_dirs("vscode", &[root.path().to_path_buf()]).is_none());
    }

    #[test]
    fn native_targets_offer_open_and_reveal_without_disclosing_a_path() {
        let targets = native_targets("Explorer");
        let catalog = serde_json::to_value(targets).unwrap();
        assert_eq!(catalog[0]["id"], "file-manager");
        assert_eq!(catalog[1]["id"], "system-default");
        assert_eq!(catalog[1]["category"], "system_default");
        assert!(catalog[0].get("kind").is_none());
    }
}
