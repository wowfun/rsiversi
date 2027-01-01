use std::process::Command;

#[test]
fn information_and_usage_errors_do_not_start_the_async_runtime() {
    for (args, code) in [
        (vec!["--version"], 0),
        (vec!["--help"], 0),
        (vec!["agent-preset", "default", "--help"], 0),
        (vec!["tui", "--help"], 0),
        (vec!["agent-preset", "unknown"], 2),
        (vec!["plugin", "list", "extra"], 2),
        (vec!["core", "recover", "extra"], 2),
        (vec!["profile", "application", "path", ""], 2),
    ] {
        let output = Command::new(env!("CARGO_BIN_EXE_rsi"))
            .env("TOKIO_WORKER_THREADS", "invalid")
            .args(&args)
            .output()
            .unwrap();
        assert_eq!(
            output.status.code(),
            Some(code),
            "{args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
}

fn isolated_cli(root: &std::path::Path) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_rsi"));
    for name in ["config", "data", "state", "cache", "tmp"] {
        command.arg(format!("--{name}-home")).arg(root.join(name));
    }
    command
}

#[test]
fn profile_list_preserves_user_and_builtin_sources_in_both_formats() {
    let root = tempfile::tempdir().unwrap();
    let run = |args: &[&str]| {
        let result = isolated_cli(root.path())
            .args(["profile", "host"])
            .args(args)
            .output()
            .unwrap();
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
        result.stdout
    };
    run(&["copy", "standard", "local"]);
    let json: serde_json::Value =
        serde_json::from_slice(&run(&["list", "--output", "json"])).unwrap();
    assert_eq!(
        json,
        serde_json::json!({
            "version": 1, "type": "host_profile_list",
            "profiles": [{"id":"local", "source":"user"}, {"id":"standard", "source":"builtin"}]
        })
    );
    assert_eq!(
        run(&["list"]),
        b"ID\tSOURCE\nlocal\tuser\nstandard\tbuiltin\n"
    );
}

#[test]
fn rejected_maintenance_cannot_reset_configuration_or_initialize_the_store() {
    let root = tempfile::tempdir().unwrap();
    let config = root.path().join("config");
    std::fs::create_dir(&config).unwrap();
    let launch = config.join("rsi.toml");
    let original = b"default_application = 'personal'\n";
    std::fs::write(&launch, original).unwrap();
    for options in [
        &["plugin", "install", "--importer"][..],
        &[
            "plugin",
            "install",
            "--importer",
            "pkg/export",
            "--program",
            "relative",
            "spec",
        ],
        &[
            "plugin",
            "install",
            "--importer",
            "pkg/export",
            "--program",
            "relative",
            "--help",
        ],
        &["profile", "application", "show", "../invalid"],
        #[cfg(unix)]
        &["addon", "enable", "../name"],
        #[cfg(unix)]
        &["addon", "uninstall", ""],
        #[cfg(unix)]
        &["addon", "install", ""],
        #[cfg(unix)]
        &["addon", "build", ""],
        #[cfg(unix)]
        &["addon", "watch", ""],
        &["profile", "host", "copy", "standard", "a/b"],
        &["profile", "host", "preview", ".."],
        #[cfg(unix)]
        &["profile", "host", "preview-edit", "standard", ""],
        #[cfg(unix)]
        &["profile", "host", "commit-edit", "standard", "path", "bad"],
    ] {
        let output = isolated_cli(root.path())
            .arg("--reset-config")
            .args(options)
            .output()
            .unwrap();
        assert_eq!(
            output.status.code(),
            Some(if options.contains(&"--help") { 0 } else { 2 })
        );
        assert_eq!(std::fs::read(&launch).unwrap(), original);
        assert_eq!(std::fs::read_dir(&config).unwrap().count(), 1);
        assert_eq!(std::fs::read_dir(root.path()).unwrap().count(), 1);
    }
}

#[test]
fn import_dry_run_refuses_pending_reset_without_recovering_it() {
    use std::io::Write as _;
    use std::path::Path;
    let root = tempfile::tempdir().unwrap();
    let paths = rsi_host::HostPaths::new(
        root.path().join("config"),
        root.path().join("data"),
        root.path().join("state"),
        root.path().join("cache"),
        root.path().join("tmp"),
    )
    .unwrap();
    let mut command = Command::new(env!("CARGO_BIN_EXE_rsi"));
    for (name, path) in [
        ("config", paths.config()),
        ("data", paths.data()),
        ("state", paths.state()),
        ("cache", paths.cache()),
        ("tmp", paths.tmp()),
    ] {
        command.arg(format!("--{name}-home")).arg(path);
    }
    for name in ["CONFIG", "DATA", "STATE", "CACHE"] {
        command.env(
            format!("XDG_{name}_HOME"),
            root.path().join(format!("default-{name}")),
        );
    }
    let configuration =
        rsi_files_native_fs::create_absolute_directory_no_follow(paths.config()).unwrap();
    rsi_files_native_fs::create_relative_private_file_no_follow(
        &configuration,
        Path::new("settings.json"),
    )
    .unwrap()
    .write_all(b"{}")
    .unwrap();
    let authority = rsi_files_native_fs::create_absolute_directory_no_follow(
        &paths.config().join("session-host"),
    )
    .unwrap();
    let intent = serde_json::to_vec(&serde_json::json!({
        "format": 2, "id": "a".repeat(32),
        "config": paths.config(), "data": paths.data(), "state": paths.state(),
        "selection": {"config": true, "state": false},
        "entries": [{"home":"config", "name":"settings.json", "directory":false}]
    }))
    .unwrap();
    rsi_files_native_fs::create_relative_private_file_no_follow(
        &authority,
        Path::new("reset.pending.json"),
    )
    .unwrap()
    .write_all(&intent)
    .unwrap();
    command.env("TOKIO_WORKER_THREADS", "invalid").arg("import");
    for name in ["config", "data", "state"] {
        let source = root.path().join("source").join(name);
        rsi_files_native_fs::create_absolute_directory_no_follow(&source).unwrap();
        command.arg(format!("--{name}-home")).arg(source);
    }
    let output = command.arg("--dry-run").output().unwrap();
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("pending reset"));
    assert_eq!(
        std::fs::read(paths.config().join("settings.json")).unwrap(),
        b"{}"
    );
    assert_eq!(
        std::fs::read(paths.config().join("session-host/reset.pending.json")).unwrap(),
        intent
    );
    assert!(!paths.data().exists());
    assert!(!paths.state().exists());
}

#[cfg(target_os = "linux")]
#[test]
fn application_selection_reads_one_launch_document() {
    use rustix::fs::inotify::{self, CreateFlags, ReadFlags, Reader, WatchFlags};

    let root = tempfile::tempdir().unwrap();
    let config = root.path().join("config");
    std::fs::create_dir(&config).unwrap();
    let launch = config.join("rsi.toml");
    std::fs::write(&launch, "default_application = 'missing-default'\n").unwrap();
    for (arguments, expected) in [
        (&[][..], "missing-default"),
        (&["run", "missing-explicit"][..], "missing-explicit"),
    ] {
        let watch = inotify::init(CreateFlags::CLOEXEC | CreateFlags::NONBLOCK).unwrap();
        inotify::add_watch(
            &watch,
            &launch,
            WatchFlags::OPEN | WatchFlags::CLOSE_NOWRITE,
        )
        .unwrap();
        let mut command = Command::new(env!("CARGO_BIN_EXE_rsi"));
        command
            .env_clear()
            .env("HOME", root.path())
            .current_dir(root.path());
        for name in ["config", "data", "state", "cache", "tmp"] {
            command
                .arg(format!("--{name}-home"))
                .arg(root.path().join(name));
        }
        let output = command.args(arguments).output().unwrap();
        assert_eq!(output.status.code(), Some(2));
        let error = String::from_utf8(output.stderr).unwrap();
        assert!(error.contains(expected), "{error}");

        let mut buffer = [std::mem::MaybeUninit::uninit(); 256];
        let mut events = Reader::new(watch, &mut buffer);
        assert_eq!(events.next().unwrap().events(), ReadFlags::OPEN);
        assert_eq!(events.next().unwrap().events(), ReadFlags::CLOSE_NOWRITE);
        assert!(
            matches!(events.next(), Err(rustix::io::Errno::AGAIN)),
            "another launch document could change {expected} during selection"
        );
    }
}

#[test]
fn paths_is_read_only_and_resolves_all_explicit_relative_roots() {
    let root = tempfile::tempdir().unwrap();
    let mut command = Command::new(env!("CARGO_BIN_EXE_rsi"));
    command.current_dir(root.path());
    for name in ["CONFIG", "DATA", "STATE", "CACHE"] {
        command.env(
            format!("XDG_{name}_HOME"),
            root.path().join(format!("default-{name}")),
        );
    }
    for name in ["config", "data", "state", "cache", "tmp"] {
        command
            .arg(format!("--{name}-home"))
            .arg(format!("./chosen/{name}"));
    }
    let output = command
        .env("TOKIO_WORKER_THREADS", "invalid")
        .args(["config", "paths"])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let paths: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    for name in ["config", "data", "state", "cache", "tmp"] {
        let expected = root.path().join("chosen").join(name);
        assert_eq!(
            std::path::Path::new(paths[name].as_str().unwrap()),
            expected
        );
        assert!(!expected.exists());
    }
    assert!(!root.path().join("chosen").exists());
}
