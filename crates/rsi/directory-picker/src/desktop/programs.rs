//! Resolve known executable names in catalog order, one PATH directory at a time.
use super::{AppLaunchKind, DiscoveredApp, LocalApp, LocalAppCategory};
#[cfg(windows)]
use std::env::split_paths as search_directories;
#[cfg(unix)]
use std::path::Path;
use std::{ffi::OsStr, path::PathBuf};

struct Candidate {
    id: &'static str,
    label: &'static str,
    names: &'static [&'static str],
    locations: &'static [&'static str],
    terminal_args: Option<&'static [&'static str]>,
    program: Option<PathBuf>,
}

fn editor(
    id: &'static str,
    label: &'static str,
    names: &'static [&'static str],
    locations: &'static [&'static str],
) -> Candidate {
    Candidate {
        id,
        label,
        names,
        locations,
        terminal_args: None,
        program: None,
    }
}
fn terminal(
    id: &'static str,
    label: &'static str,
    names: &'static [&'static str],
    args: &'static [&'static str],
) -> Candidate {
    Candidate {
        id,
        label,
        names,
        locations: &[],
        terminal_args: Some(args),
        program: None,
    }
}

#[cfg(windows)]
fn programs() -> [Candidate; 12] {
    [
        editor(
            "vscode",
            "VS Code",
            &["Code.exe"],
            &[
                "Programs/Microsoft VS Code/Code.exe",
                "Microsoft VS Code/Code.exe",
            ],
        ),
        editor(
            "vscode-insiders",
            "VS Code Insiders",
            &["Code - Insiders.exe"],
            &[
                "Programs/Microsoft VS Code Insiders/Code - Insiders.exe",
                "Microsoft VS Code Insiders/Code - Insiders.exe",
            ],
        ),
        editor(
            "cursor",
            "Cursor",
            &["Cursor.exe"],
            &["Programs/cursor/Cursor.exe", "cursor/Cursor.exe"],
        ),
        editor(
            "zed",
            "Zed",
            &["Zed.exe"],
            &["Programs/Zed/Zed.exe", "Zed/Zed.exe"],
        ),
        editor(
            "windsurf",
            "Windsurf",
            &["Windsurf.exe"],
            &["Programs/Windsurf/Windsurf.exe", "Windsurf/Windsurf.exe"],
        ),
        editor(
            "intellij",
            "IntelliJ IDEA",
            &["idea64.exe"],
            &[
                "Programs/IntelliJ IDEA Ultimate/bin/idea64.exe",
                "Programs/IntelliJ IDEA Community Edition/bin/idea64.exe",
            ],
        ),
        editor(
            "rustrover",
            "RustRover",
            &["rustrover64.exe"],
            &["Programs/RustRover/bin/rustrover64.exe"],
        ),
        editor(
            "webstorm",
            "WebStorm",
            &["webstorm64.exe"],
            &["Programs/WebStorm/bin/webstorm64.exe"],
        ),
        editor(
            "pycharm",
            "PyCharm",
            &["pycharm64.exe"],
            &["Programs/PyCharm/bin/pycharm64.exe"],
        ),
        editor(
            "goland",
            "GoLand",
            &["goland64.exe"],
            &["Programs/GoLand/bin/goland64.exe"],
        ),
        terminal("windows-terminal", "Windows Terminal", &["wt.exe"], &["-d"]),
        terminal(
            "powershell",
            "PowerShell",
            &[],
            &["-NoExit", "-WorkingDirectory"],
        ),
    ]
}

#[cfg(unix)]
fn programs() -> [Candidate; 17] {
    [
        editor(
            "vscode",
            "VS Code",
            &["code"],
            &["/usr/bin/code", "/usr/share/code/code", "/snap/bin/code"],
        ),
        editor(
            "vscode-insiders",
            "VS Code Insiders",
            &["code-insiders"],
            &["/usr/bin/code-insiders"],
        ),
        editor("cursor", "Cursor", &["cursor"], &["/usr/bin/cursor"]),
        editor(
            "zed",
            "Zed",
            &["zed", "zeditor"],
            &["/usr/bin/zed", "/usr/bin/zeditor"],
        ),
        editor(
            "windsurf",
            "Windsurf",
            &["windsurf"],
            &["/usr/bin/windsurf"],
        ),
        editor("intellij", "IntelliJ IDEA", &["idea"], &[]),
        editor("rustrover", "RustRover", &["rustrover"], &[]),
        editor("webstorm", "WebStorm", &["webstorm"], &[]),
        editor("pycharm", "PyCharm", &["pycharm"], &[]),
        editor("goland", "GoLand", &["goland"], &[]),
        terminal("ghostty", "Ghostty", &["ghostty"], &["--working-directory"]),
        terminal("wezterm", "WezTerm", &["wezterm"], &["start", "--cwd"]),
        terminal("kitty", "Kitty", &["kitty"], &["--directory"]),
        terminal(
            "alacritty",
            "Alacritty",
            &["alacritty"],
            &["--working-directory"],
        ),
        terminal(
            "gnome-terminal",
            "GNOME Terminal",
            &["gnome-terminal"],
            &["--working-directory"],
        ),
        terminal("konsole", "Konsole", &["konsole"], &["--workdir"]),
        terminal(
            "xfce4-terminal",
            "XFCE Terminal",
            &["xfce4-terminal"],
            &["--working-directory"],
        ),
    ]
}

#[cfg(unix)]
fn search_directories(path: &OsStr) -> impl Iterator<Item = &Path> {
    use std::os::unix::ffi::OsStrExt;
    let mut seen = std::collections::HashSet::new();
    path.as_bytes()
        .split(|&byte| byte == b':')
        .filter(move |entry| seen.insert(*entry))
        .map(|entry| Path::new(OsStr::from_bytes(entry)))
}

fn resolve_path(programs: &mut [Candidate], path: &OsStr) {
    for directory in search_directories(path) {
        #[cfg(target_os = "linux")]
        let handle = {
            use rustix::fs::{Mode, OFlags, open};
            let base = if directory.as_os_str().is_empty() {
                Path::new(".")
            } else {
                directory
            };
            match open(
                base,
                OFlags::CLOEXEC | OFlags::DIRECTORY | OFlags::PATH,
                Mode::empty(),
            ) {
                Ok(fd) => Some(fd),
                Err(rustix::io::Errno::NOENT | rustix::io::Errno::NOTDIR) => continue,
                // Descriptor limits need not prevent ordinary absolute lookups.
                Err(_) => None,
            }
        };
        let mut pending = false;
        for spec in programs
            .iter_mut()
            .filter(|p| p.program.is_none() && !p.names.is_empty())
        {
            spec.program = spec.names.iter().find_map(|&name| {
                #[cfg(target_os = "linux")]
                if let Some(fd) = &handle {
                    use rustix::fs::{AtFlags, FileType, statat};
                    let info = statat(fd, name, AtFlags::empty()).ok()?;
                    return (FileType::from_raw_mode(info.st_mode) == FileType::RegularFile)
                        .then(|| directory.join(name));
                }
                let candidate = directory.join(name);
                candidate.is_file().then_some(candidate)
            });
            pending |= spec.program.is_none();
        }
        if !pending {
            break;
        }
    }
}

#[cfg(windows)]
fn installed(programs: &mut [Candidate], system: Option<&std::path::Path>) {
    let roots = ["LOCALAPPDATA", "ProgramFiles", "ProgramFiles(x86)"]
        .map(|key| std::env::var_os(key).map(PathBuf::from));
    for spec in programs {
        spec.program = match spec.id {
            "powershell" => system
                .map(|base| base.join("System32/WindowsPowerShell/v1.0/powershell.exe"))
                .filter(|p| p.is_file()),
            "windows-terminal" => roots[0]
                .as_ref()
                .map(|base| base.join("Microsoft/WindowsApps/wt.exe"))
                .filter(|p| p.is_file()),
            _ => roots.iter().flatten().find_map(|base| {
                spec.locations
                    .iter()
                    .map(|name| base.join(name))
                    .find(|p| p.is_file())
            }),
        };
    }
}

pub(super) fn discover_apps(only: Option<&str>) -> Vec<DiscoveredApp> {
    let mut catalog = programs();
    let programs = match only {
        Some(id) => match catalog.iter_mut().find(|app| app.id == id) {
            Some(app) => std::slice::from_mut(app),
            None => return Vec::new(),
        },
        None => &mut catalog[..],
    };
    let mut apps = Vec::new();
    let path = std::env::var_os("PATH");
    #[cfg(windows)]
    let manager = {
        let system = std::env::var_os("SystemRoot").map(PathBuf::from);
        installed(programs, system.as_deref());
        (only.is_none() && system.is_some_and(|p| p.join("explorer.exe").is_file()))
            .then_some("Explorer")
    };
    #[cfg(unix)]
    let manager = if only.is_some() {
        None
    } else if super::wsl() {
        Some("Explorer")
    } else if path
        .as_ref()
        .is_some_and(|p| search_directories(p).any(|d| d.join("xdg-open").is_file()))
    {
        Some("File Manager")
    } else {
        None
    };
    if let Some(label) = manager {
        apps.extend(super::native_targets(label));
    }
    if let Some(path) = path
        && programs
            .iter()
            .any(|p| p.program.is_none() && !p.names.is_empty())
    {
        resolve_path(programs, &path);
    }
    for spec in programs {
        #[cfg(unix)]
        if spec.program.is_none() {
            spec.program = spec
                .locations
                .iter()
                .map(Path::new)
                .find(|p| p.is_file())
                .map(Path::to_owned);
        }
        if let Some(program) = spec.program.take() {
            let directory_only = spec.terminal_args.is_some();
            apps.push(DiscoveredApp {
                public: LocalApp {
                    id: spec.id.into(),
                    label: spec.label.into(),
                    category: if directory_only {
                        LocalAppCategory::Terminal
                    } else {
                        LocalAppCategory::Editor
                    },
                    has_icon: super::has_platform_icon(spec.id),
                },
                icon: std::sync::OnceLock::new(),
                kind: AppLaunchKind::Direct {
                    program,
                    pre_args: spec.terminal_args.unwrap_or_default(),
                    directory_only,
                },
            });
        }
    }
    apps
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[test]
    fn repeated_search_directories_keep_first_position_and_exact_bytes() {
        use std::os::unix::ffi::OsStrExt;
        let path = OsStr::from_bytes(b"/bin::/local/\xff:/bin:/alias::/local/\xff");
        assert_eq!(
            search_directories(path).collect::<Vec<_>>(),
            [
                Path::new("/bin"),
                Path::new(""),
                Path::new(OsStr::from_bytes(b"/local/\xff")),
                Path::new("/alias"),
            ]
        );
    }

    #[test]
    fn path_order_then_alias_order_with_missing_directories_and_non_files() {
        let temp = tempfile::tempdir().unwrap();
        let first = temp.path().join("first bin");
        let later = temp.path().join("later bin");
        std::fs::create_dir_all(first.join("preferred")).unwrap();
        std::fs::create_dir(&later).unwrap();
        for (dir, names) in [
            (&first, &["alternate", "tool2", "tool1"][..]),
            (&later, &["preferred", "only-later", "tool1"][..]),
        ] {
            for name in names {
                std::fs::write(dir.join(name), []).unwrap();
            }
        }
        let path = std::env::join_paths([&temp.path().join("missing"), &first, &later]).unwrap();
        let mut candidates = [
            editor("a", "A", &["preferred", "alternate"], &[]),
            editor("b", "B", &["tool1", "tool2"], &[]),
            editor("c", "C", &["only-later"], &[]),
            editor("d", "D", &["missing"], &[]),
            editor("e", "E", &["tool1"], &[]),
        ];
        let fixed = later.join("preferred");
        candidates[4].program = Some(fixed.clone());
        resolve_path(&mut candidates, &path);
        assert_eq!(
            candidates.map(|c| c.program),
            [
                Some(first.join("alternate")),
                Some(first.join("tool1")),
                Some(later.join("only-later")),
                None,
                Some(fixed)
            ]
        );
    }

    #[cfg(unix)]
    #[test]
    fn path_follows_search_directory_and_executable_links_and_skips_broken_links() {
        use std::os::unix::fs::symlink;
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path().join("real");
        let alias = temp.path().join("alias");
        std::fs::create_dir(&dir).unwrap();
        symlink(&dir, &alias).unwrap();
        std::fs::write(dir.join("target"), []).unwrap();
        symlink("target", dir.join("editor")).unwrap();
        symlink("missing", dir.join("broken")).unwrap();
        let mut programs = [editor("code", "Code", &["broken", "editor"], &[])];
        resolve_path(&mut programs, alias.as_os_str());
        assert_eq!(programs[0].program, Some(alias.join("editor")));
    }
}
