#![cfg(unix)]

use rsi_files_native_fs::*;
use std::os::unix::fs::{FileTypeExt as _, OpenOptionsExt as _, symlink};
use std::{
    fs,
    io::{Read as _, Write as _},
    path::Path,
};

#[cfg(target_os = "linux")]
#[test]
fn change_signals_follow_the_opened_objects_after_an_ancestor_is_replaced() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let dir = root.join("folder");
    let saved = root.join("saved");
    fs::create_dir(&dir).unwrap();
    fs::write(dir.join("file"), "before").unwrap();
    let opened = open_absolute_directory_no_follow(&dir).unwrap();
    let file = open_relative_file_no_follow(&opened, Path::new("file")).unwrap();
    fs::rename(&dir, &saved).unwrap();
    fs::create_dir(&dir).unwrap();
    let mut namespace = fs::File::from(opened.arm_change_signal(None).unwrap().0);
    let mut content = fs::File::from(arm_file_change_signal(None, &file).unwrap().0);
    fs::write(dir.join("file"), "new location").unwrap();
    if let Ok(current) = named_stamp(&dir.join("file")) {
        let retained = file_stamp(&file).unwrap();
        assert_ne!(current, retained);
        assert_eq!(named_stamp(&saved.join("file")).unwrap(), retained);
        let link = root.join("redirect");
        symlink(&saved, &link).unwrap();
        assert!(named_stamp(&link.join("file")).is_err());
    }
    assert_eq!(fs::read(saved.join("file")).unwrap(), b"before");
    let mut events = [0; 512];
    for signal in [&mut namespace, &mut content] {
        assert_eq!(
            signal.read(&mut events).unwrap_err().kind(),
            std::io::ErrorKind::WouldBlock
        );
    }
    fs::write(saved.join("file"), "edited").unwrap();
    fs::write(saved.join("new"), "added").unwrap();
    for signal in [&mut namespace, &mut content] {
        assert!(signal.read(&mut events).unwrap() > 0);
    }
}

#[cfg(target_os = "linux")]
#[test]
fn disarmed_change_signal_drains_queued_events_and_rearms_cleanly() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    fs::write(root.join("a"), "one").unwrap();
    fs::write(root.join("b"), "two").unwrap();
    let dir = open_absolute_directory_no_follow(&root).unwrap();
    let file_a = open_relative_file_no_follow(&dir, Path::new("a")).unwrap();
    let file_b = open_relative_file_no_follow(&dir, Path::new("b")).unwrap();

    // Unfired watch: disarm removes watch + drains IN_IGNORED synchronously.
    let (fd, wd) = arm_file_change_signal(None, &file_a).unwrap();
    disarm_change_signal(&fd, wd).unwrap();

    // Fired one-shot watch: disarm tolerates auto-removed mark and drains event.
    let (fd, wd) = arm_file_change_signal(Some(fd), &file_a).unwrap();
    fs::write(root.join("a"), "changed").unwrap();
    disarm_change_signal(&fd, wd).unwrap();

    // The same pool serves file previews and directory listings.
    let (fd, wd) = dir.arm_change_signal(Some(fd)).unwrap();
    fs::write(root.join("new-entry"), "new").unwrap();
    disarm_change_signal(&fd, wd).unwrap();

    // Re-armed on a second file: starts WouldBlock and wakes on write to file_b.
    let (fd, wd) = arm_file_change_signal(Some(fd), &file_b).unwrap();
    let mut reader = fs::File::from(fd);
    let mut events = [0_u8; 512];
    assert_eq!(
        reader.read(&mut events).unwrap_err().kind(),
        std::io::ErrorKind::WouldBlock
    );
    fs::write(root.join("b"), "updated").unwrap();
    assert!(reader.read(&mut events).unwrap() > 0);
    disarm_change_signal(&reader.into(), wd).unwrap();
}

#[test]
fn lock_files_reuse_only_regular_children_of_the_retained_directory() {
    let temp = tempfile::tempdir().unwrap();
    let base = temp.path().canonicalize().unwrap();
    let dir = base.join("dir");
    let saved = base.join("saved");
    fs::create_dir(&dir).unwrap();
    let parent = open_absolute_directory_no_follow(&dir).unwrap();
    fs::rename(&dir, &saved).unwrap();
    fs::create_dir(&dir).unwrap();
    let name = Path::new("publisher.lock");
    parent
        .open_lock_file(name)
        .unwrap()
        .write_all(b"version")
        .unwrap();
    let mut contents = String::new();
    parent
        .open_lock_file(name)
        .unwrap()
        .read_to_string(&mut contents)
        .unwrap();
    assert_eq!(contents, "version");
    assert!(!dir.join(name).try_exists().unwrap());
    assert!(parent.open_lock_file(Path::new("../other")).is_err());

    let alias = saved.join("alias");
    symlink(name, &alias).unwrap();
    assert!(parent.open_lock_file(Path::new("alias")).is_err());
    fs::remove_file(&alias).unwrap();
    fs::hard_link(saved.join(name), &alias).unwrap();
    assert!(parent.open_lock_file(name).is_err());
}

#[test]
fn relative_opens_use_one_available_descriptor_when_supported() {
    const CHILD: &str = "RSI_NATIVE_FS_DESCRIPTOR_BUDGET_CHILD";
    if std::env::var_os(CHILD).is_none() {
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "relative_opens_use_one_available_descriptor_when_supported",
                "--nocapture",
                "--test-threads=1",
            ])
            .env(CHILD, "1")
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        return;
    }

    let temporary = tempfile::tempdir().unwrap();
    let base = temporary.path().canonicalize().unwrap();
    fs::write(base.join("value"), "inside").unwrap();
    fs::create_dir_all(base.join("folder/child")).unwrap();
    fs::write(base.join("folder/child/name"), "child").unwrap();
    let root = open_absolute_directory_no_follow(&base).unwrap();
    let limits = rustix::process::getrlimit(rustix::process::Resource::Nofile);
    rustix::process::setrlimit(
        rustix::process::Resource::Nofile,
        rustix::process::Rlimit {
            current: Some(limits.current.unwrap_or(64).min(64)),
            ..limits
        },
    )
    .unwrap();
    let mut occupied = Vec::new();
    loop {
        match fs::File::open("/dev/null") {
            Ok(file) => occupied.push(file),
            Err(error) => {
                assert_eq!(error.raw_os_error(), Some(libc::EMFILE));
                break;
            }
        }
    }
    drop(occupied.pop().unwrap());
    #[cfg(target_os = "linux")]
    {
        use rustix::fs::{CWD, Mode, OFlags, ResolveFlags, openat2};
        let supported = match openat2(
            CWD,
            "/",
            OFlags::DIRECTORY,
            Mode::empty(),
            ResolveFlags::NO_SYMLINKS,
        ) {
            Ok(_) => true,
            Err(rustix::io::Errno::NOSYS) => false,
            Err(error) => panic!("openat2 failed: {error}"),
        };
        if supported {
            open_absolute_directory_no_follow(&base.join("folder")).unwrap();
            open_relative_directory_no_follow(&root, Path::new("folder/child")).unwrap();
            let mut value = String::new();
            open_relative_file_no_follow(&root, Path::new("folder/child/name"))
                .unwrap()
                .read_to_string(&mut value)
                .unwrap();
            assert_eq!(value, "child");
        }
    }
    let directory = open_relative_directory_no_follow(&root, Path::new("folder")).map(drop);
    let opened = open_relative_file_no_follow(&root, Path::new("value"));
    drop(occupied);
    rustix::process::setrlimit(rustix::process::Resource::Nofile, limits).unwrap();
    directory.unwrap();
    let mut value = String::new();
    opened.unwrap().read_to_string(&mut value).unwrap();
    assert_eq!(value, "inside");
}

#[cfg(target_os = "linux")]
#[test]
fn roots_can_exceed_the_kernel_path_buffer() {
    let temporary = tempfile::tempdir().unwrap();
    let mut deep = temporary.path().canonicalize().unwrap();
    let segment = "d".repeat(200);
    while deep.as_os_str().len() < 4200 {
        deep.push(&segment);
    }
    let created = create_absolute_directory_no_follow(&deep).unwrap();
    let reopened = open_absolute_directory_no_follow(&deep).unwrap();
    assert_eq!(created.stamp().unwrap(), reopened.stamp().unwrap());
    let root = temporary.path().canonicalize().unwrap();
    let relative = deep.strip_prefix(&root).unwrap();
    let root = open_absolute_directory_no_follow(&root).unwrap();
    let child = open_relative_directory_no_follow(&root, relative).unwrap();
    assert_eq!(created.stamp().unwrap(), child.stamp().unwrap());
    let missing = open_relative_file_no_follow(&root, &relative.join("missing")).unwrap_err();
    assert_eq!(missing.kind(), std::io::ErrorKind::NotFound);
}

#[test]
fn a_single_name_is_an_exact_component() {
    let temporary = tempfile::tempdir().unwrap();
    let base = temporary.path().canonicalize().unwrap();
    fs::create_dir(base.join("folder")).unwrap();
    let root = open_absolute_directory_no_follow(&base).unwrap();
    assert_eq!(
        root.child_kind(Path::new("folder")).unwrap(),
        EntryKind::Directory
    );
    for name in [
        "folder/",
        "folder/.",
        "./folder",
        "folder/child",
        ".",
        "..",
        "",
        "n\0ul",
    ] {
        let error = root.child_kind(Path::new(name)).unwrap_err();
        assert_eq!(error.kind(), std::io::ErrorKind::InvalidInput, "{name:?}");
    }
}

#[test]
fn roots_and_relative_opens_reject_links_and_parent_traversal() {
    let temporary = tempfile::tempdir().unwrap();
    let base = temporary.path().canonicalize().unwrap();
    fs::create_dir_all(base.join("inside/sub")).unwrap();
    fs::create_dir(base.join("outside")).unwrap();
    fs::write(base.join("outside/private"), "outside").unwrap();
    fs::write(base.join("inside/value"), "inside").unwrap();
    symlink(base.join("outside"), base.join("inside/link")).unwrap();
    symlink(base.join("outside/private"), base.join("inside/file-link")).unwrap();
    symlink(base.join("inside"), base.join("alias")).unwrap();
    assert!(open_absolute_directory_no_follow(&base.join("alias")).is_err());
    assert!(open_absolute_directory_no_follow(&base.join("alias/sub")).is_err());
    assert!(open_absolute_directory_no_follow(Path::new("relative")).is_err());
    let root = open_absolute_directory_no_follow(&base.join("inside")).unwrap();
    for path in [
        "../outside",
        "sub/../../outside",
        "sub/../sub",
        "./sub",
        "/",
    ] {
        assert!(
            open_relative_directory_no_follow(&root, Path::new(path)).is_err(),
            "{path}"
        );
    }
    for path in [
        "../outside/private",
        "sub/../../outside/private",
        "sub/../value",
        "./value",
        "/outside/private",
        "link/private",
        "file-link",
        "",
    ] {
        assert!(
            open_relative_file_no_follow(&root, Path::new(path)).is_err(),
            "{path}"
        );
    }
    assert!(is_link_rejection(
        &open_relative_directory_no_follow(&root, Path::new("link")).unwrap_err()
    ));
    assert_eq!(
        fs::read_to_string(base.join("outside/private")).unwrap(),
        "outside"
    );
}

#[test]
fn retained_root_and_child_handles_survive_path_replacement_without_following_new_links() {
    let temporary = tempfile::tempdir().unwrap();
    let base = temporary.path().canonicalize().unwrap();
    fs::create_dir_all(base.join("root/sub")).unwrap();
    fs::create_dir(base.join("outside")).unwrap();
    fs::write(base.join("root/sub/value"), "inside").unwrap();
    fs::write(base.join("outside/value"), "outside").unwrap();
    let root = open_absolute_directory_no_follow(&base.join("root")).unwrap();
    let child = open_relative_directory_no_follow(&root, Path::new("sub")).unwrap();
    fs::rename(base.join("root"), base.join("old-root")).unwrap();
    symlink(base.join("outside"), base.join("root")).unwrap();
    let mut value = String::new();
    open_relative_file_no_follow(&root, Path::new("sub/value"))
        .unwrap()
        .read_to_string(&mut value)
        .unwrap();
    assert_eq!(value, "inside");
    fs::rename(base.join("old-root/sub"), base.join("old-root/moved")).unwrap();
    symlink(base.join("outside"), base.join("old-root/sub")).unwrap();
    assert!(open_relative_file_no_follow(&root, Path::new("sub/value")).is_err());
    value.clear();
    let cloned = open_relative_directory_no_follow(&child, Path::new("")).unwrap();
    drop(child);
    drop(root);
    open_relative_file_no_follow(&cloned, Path::new("value"))
        .unwrap()
        .read_to_string(&mut value)
        .unwrap();
    assert_eq!(value, "inside");
}

#[test]
fn adopting_an_opened_directory_preserves_identity_after_name_replacement() {
    let temporary = tempfile::tempdir().unwrap();
    let base = temporary.path().canonicalize().unwrap();
    fs::create_dir(base.join("selected")).unwrap();
    fs::write(base.join("selected/original"), "owned").unwrap();
    let root = open_absolute_directory_no_follow(&base).unwrap();
    let file = open_relative_file_no_follow(&root, Path::new("selected")).unwrap();
    fs::rename(base.join("selected"), base.join("moved")).unwrap();
    fs::create_dir(base.join("selected")).unwrap();
    fs::write(base.join("selected/replacement"), "new").unwrap();
    let directory = Directory::from_opened_file(file).unwrap();
    let names = directory
        .entries()
        .unwrap()
        .map(|entry| entry.unwrap().file_name())
        .collect::<Vec<_>>();
    assert_eq!(names, [std::ffi::OsString::from("original")]);
    assert!(
        Directory::from_opened_file(
            open_relative_file_no_follow(&directory, Path::new("original")).unwrap()
        )
        .is_err()
    );
}

#[test]
fn file_handle_is_read_only_and_fifo_open_has_nonblocking_flags() {
    let temporary = tempfile::tempdir().unwrap();
    let base = temporary.path().canonicalize().unwrap();
    fs::write(base.join("regular"), "retained").unwrap();
    let root = open_absolute_directory_no_follow(&base).unwrap();
    let mut file = open_relative_file_no_follow(&root, Path::new("regular")).unwrap();
    assert!(file.write_all(b"changed").is_err());
    assert_eq!(
        fs::read_to_string(base.join("regular")).unwrap(),
        "retained"
    );
    assert!(
        std::process::Command::new("mkfifo")
            .arg(base.join("fifo"))
            .status()
            .unwrap()
            .success()
    );
    // Keep both ends open so a regression in O_NONBLOCK fails the flag assertion
    // instead of blocking this test's own process indefinitely.
    let reader = fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NONBLOCK)
        .open(base.join("fifo"))
        .unwrap();
    let writer = fs::OpenOptions::new()
        .write(true)
        .open(base.join("fifo"))
        .unwrap();
    let fifo = open_relative_file_no_follow(&root, Path::new("fifo")).unwrap();
    assert!(fifo.metadata().unwrap().file_type().is_fifo());
    assert!(
        rustix::fs::fcntl_getfl(&fifo)
            .unwrap()
            .contains(rustix::fs::OFlags::NONBLOCK)
    );
    assert!(
        rustix::io::fcntl_getfd(&fifo)
            .unwrap()
            .contains(rustix::io::FdFlags::CLOEXEC)
    );
    drop((reader, writer));
}

#[test]
fn creating_private_roots_rejects_traversal_before_mutation_and_never_follows_links() {
    for create in [
        create_absolute_directory_no_follow,
        create_absolute_directory_and_sync_no_follow,
    ] {
        check_private_root_creation(create);
    }
}

fn check_private_root_creation(create: fn(&Path) -> std::io::Result<Directory>) {
    use std::os::unix::fs::PermissionsExt as _;
    let temporary = tempfile::tempdir().unwrap();
    let base = temporary.path().canonicalize().unwrap();
    let path = base.join("new/private/store");
    let root = create(&path).unwrap();
    assert_eq!(
        fs::metadata(&path).unwrap().permissions().mode() & 0o777,
        0o700
    );
    fs::write(path.join("value"), b"owned").unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o750)).unwrap();
    drop(create(&path).unwrap());
    assert_eq!(
        fs::metadata(&path).unwrap().permissions().mode() & 0o777,
        0o750
    );
    assert!(create(&base.join("not-created/../escape")).is_err());
    assert!(!base.join("not-created").exists());
    assert!(create(Path::new("relative")).is_err());
    assert!(create(&base.join("not-created/nul\0suffix")).is_err());
    assert!(!base.join("not-created").exists());
    fs::create_dir(base.join("outside")).unwrap();
    symlink(base.join("outside"), base.join("alias")).unwrap();
    assert!(create(&base.join("alias/escaped")).is_err());
    assert!(!base.join("outside/escaped").exists());
    fs::rename(&path, path.with_file_name("moved")).unwrap();
    symlink(base.join("outside"), &path).unwrap();
    fs::write(path.with_file_name("moved").join("after"), b"same owner").unwrap();
    let mut retained = Vec::new();
    open_relative_file_no_follow(&root, Path::new("after"))
        .unwrap()
        .read_to_end(&mut retained)
        .unwrap();
    assert_eq!(retained, b"same owner");
    assert!(!base.join("outside/after").exists());
    assert_eq!(
        fs::read(path.with_file_name("moved").join("after")).unwrap(),
        b"same owner"
    );
}

#[test]
fn nul_in_a_later_component_is_rejected_before_creating_a_parent() {
    let temporary = tempfile::tempdir().unwrap();
    let base = temporary.path().canonicalize().unwrap();
    assert!(create_absolute_directory_no_follow(&base.join("not-created/nul\0suffix")).is_err());
    assert!(!base.join("not-created").exists());
}

#[test]
fn explicit_root_alias_resolution_preserves_unopened_and_symlinked_suffixes() {
    let temporary = tempfile::tempdir().unwrap();
    let base = temporary.path().canonicalize().unwrap();
    fs::create_dir(base.join("outside")).unwrap();
    symlink(base.join("outside"), base.join("link")).unwrap();
    let logical = base.join("link/unopened");
    let resolved = resolve_absolute_root_alias(&logical, false).unwrap();
    assert_eq!(resolved, logical);
    assert!(create_absolute_directory_no_follow(&resolved).is_err());
    assert!(!base.join("outside/unopened").exists());
    // Read only OS-owned prefixes; the suffix is an isolated, never-opened name.
    for prefix in ["/tmp", "/var", "/bin"] {
        let suffix = temporary.path().file_name().unwrap();
        let logical = Path::new(prefix).join(suffix).join("unopened");
        assert_eq!(
            resolve_absolute_root_alias(&logical, false).unwrap(),
            fs::canonicalize(prefix)
                .unwrap()
                .join(suffix)
                .join("unopened")
        );
    }
    for invalid in ["relative", "/missing/../escape", "/tmp/nul\0suffix"] {
        assert!(resolve_absolute_root_alias(Path::new(invalid), true).is_err());
    }
    assert_eq!(
        resolve_absolute_root_alias(Path::new("/"), false).unwrap(),
        Path::new("/")
    );
    let absent = Path::new("/")
        .join(format!(
            "rsi-absent-{}",
            temporary.path().file_name().unwrap().to_str().unwrap()
        ))
        .join("suffix");
    assert!(!absent.parent().unwrap().exists());
    assert!(resolve_absolute_root_alias(&absent, false).is_err());
    assert_eq!(resolve_absolute_root_alias(&absent, true).unwrap(), absent);
}

#[test]
fn enumeration_retains_its_original_authority_after_root_replacement() {
    let temporary = tempfile::tempdir().unwrap();
    let base = temporary.path().canonicalize().unwrap();
    fs::create_dir(base.join("root")).unwrap();
    fs::create_dir(base.join("outside")).unwrap();
    fs::write(base.join("root/inside"), "owned").unwrap();
    fs::write(base.join("outside/private"), "outside").unwrap();
    symlink(base.join("outside"), base.join("root/link")).unwrap();
    let root = open_absolute_directory_no_follow(&base.join("root")).unwrap();
    let entries = root.entries().unwrap();
    fs::rename(base.join("root"), base.join("moved")).unwrap();
    symlink(base.join("outside"), base.join("root")).unwrap();
    drop(root);
    let observed = entries
        .map(|entry| {
            let entry = entry.unwrap();
            (entry.file_name(), entry.file_type().unwrap())
        })
        .collect::<std::collections::BTreeMap<_, _>>();
    assert_eq!(observed.len(), 2);
    assert_eq!(observed[std::ffi::OsStr::new("inside")], EntryKind::File);
    assert_eq!(observed[std::ffi::OsStr::new("link")], EntryKind::Link);
    assert!(!observed.contains_key(std::ffi::OsStr::new("private")));
}

#[test]
fn removing_a_link_keeps_the_external_object_and_refuses_regular_files() {
    let temporary = tempfile::tempdir().unwrap();
    let path = temporary.path().canonicalize().unwrap();
    fs::write(path.join("outside"), b"keep").unwrap();
    symlink(path.join("outside"), path.join("link")).unwrap();
    let directory = open_absolute_directory_no_follow(&path).unwrap();
    assert!(directory.remove_link(Path::new("outside")).is_err());
    directory.remove_link(Path::new("link")).unwrap();
    assert_eq!(fs::read(path.join("outside")).unwrap(), b"keep");
    assert!(fs::symlink_metadata(path.join("link")).is_err());
}
