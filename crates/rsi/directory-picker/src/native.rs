use rsi_api_protocol::measure_json;
use rsi_directory_picker_api::{
    CreateRequest, Created, Entry, Failure, GUARANTEED_LISTING_TEXT, ListRequest, Listing,
    MAXIMUM_ENTRIES, MAXIMUM_PATH, MAXIMUM_REPLY, Result, validate_path,
};
use rsi_files_native_fs::{
    Directory as Dir, create_workspace_directory_no_follow, open_absolute_directory_no_follow,
};
#[cfg(unix)]
use std::os::unix::fs::MetadataExt as _;
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
};
use tokio_util::sync::CancellationToken;
#[allow(clippy::needless_pass_by_value)] // map_err consumes the I/O error at this boundary.
fn io(error: std::io::Error) -> Failure {
    Failure::Io {
        message: error.kind().to_string(),
    }
}
fn path_text(path: &Path) -> Result<String> {
    let value = path.to_str().ok_or(Failure::Invalid)?;
    #[cfg(unix)]
    let value = value.to_owned();
    #[cfg(windows)]
    let value = value.replace('\\', "/");
    validate_path(&value)?;
    Ok(value)
}
fn check(stop: &CancellationToken) -> Result<()> {
    rsi_counters::observe!(Verification);
    if stop.is_cancelled() {
        Err(Failure::Cancelled)
    } else {
        Ok(())
    }
}
fn physical(path: &Path, stop: &CancellationToken) -> Result<PathBuf> {
    check(stop)?;
    if !path.is_absolute() {
        return Err(Failure::Invalid);
    }
    #[cfg(unix)]
    {
        std::fs::canonicalize(path).map_err(io)
    }
    #[cfg(windows)]
    {
        let text = path.to_str().ok_or(Failure::Invalid)?;
        let mut normalized = text.replace('\\', "/");
        while normalized.len() > 3 && normalized.ends_with('/') {
            normalized.pop();
        }
        if normalized.len() >= 3
            && normalized.as_bytes()[0].is_ascii_alphabetic()
            && normalized.as_bytes()[1] == b':'
        {
            normalized.replace_range(..1, &normalized[..1].to_ascii_uppercase());
        }
        // The shared owner refuses UNC, device paths and every reparse component.
        let normalized = PathBuf::from(normalized);
        rsi_files_native_fs::validate_absolute_path(&normalized).map_err(io)?;
        Ok(normalized)
    }
}

pub(super) fn desktop_directory(path: &str, stop: &CancellationToken) -> Result<PathBuf> {
    let directory = physical(Path::new(path), stop)?;
    open_absolute_directory_no_follow(&directory).map_err(io)?;
    Ok(directory)
}

pub(super) fn desktop_target(path: &str, stop: &CancellationToken) -> Result<(PathBuf, bool)> {
    let target = physical(Path::new(path), stop)?;
    #[cfg(windows)]
    if let (Some(parent), Some(name)) = (target.parent(), target.file_name()) {
        let directory = open_absolute_directory_no_follow(parent).map_err(io)?;
        return match directory.child_kind(Path::new(name)).map_err(io)? {
            rsi_files_native_fs::EntryKind::File => Ok((target, false)),
            rsi_files_native_fs::EntryKind::Directory => Ok((target, true)),
            _ => Err(Failure::Invalid),
        };
    }
    #[cfg(unix)]
    {
        let metadata = std::fs::symlink_metadata(&target).map_err(io)?;
        if metadata.is_file() {
            return Ok((target, false));
        }
        if !metadata.is_dir() {
            return Err(Failure::Invalid);
        }
    }
    open_absolute_directory_no_follow(&target).map_err(io)?;
    Ok((target, true))
}

#[cfg(all(test, windows))]
mod windows_tests {
    use super::*;
    #[test]
    fn desktop_file_must_not_traverse_a_directory_junction() {
        let root = tempfile::tempdir().unwrap();
        let file = root.path().join("real/document.txt");
        std::fs::create_dir(root.path().join("real")).unwrap();
        std::fs::write(&file, []).unwrap();
        let setup = std::process::Command::new("cmd.exe")
            .current_dir(root.path())
            .args(["/D", "/C", "mklink", "/J", "alias", "real"])
            .output()
            .unwrap();
        assert!(setup.status.success(), "{setup:?}");
        let stop = CancellationToken::new();
        assert!(!desktop_target(file.to_str().unwrap(), &stop).unwrap().1);
        assert!(
            desktop_target(root.path().join("real").to_str().unwrap(), &stop)
                .unwrap()
                .1
        );
        let drive = root.path().ancestors().last().unwrap();
        assert!(desktop_target(drive.to_str().unwrap(), &stop).unwrap().1);
        let alias = root.path().join("alias");
        assert!(desktop_target(alias.to_str().unwrap(), &stop).is_err());
        let linked = alias.join("document.txt");
        assert!(std::fs::metadata(&linked).unwrap().is_file());
        assert!(desktop_target(linked.to_str().unwrap(), &stop).is_err());
    }

    #[test]
    fn long_utf8_drive_names_do_not_hide_siblings() {
        let root = tempfile::tempdir().unwrap();
        let existing = "界".repeat(86);
        let created = "录".repeat(100);
        std::fs::create_dir(root.path().join("alpha")).unwrap();
        std::fs::create_dir(root.path().join(&existing)).unwrap();
        let request = ListRequest { path: None };
        let read = || {
            let value = list(
                request.clone(),
                Some(root.path().into()),
                CancellationToken::new(),
            )
            .unwrap();
            value.validate(&request).unwrap();
            assert!(!value.unrepresentable);
            value
        };
        let original = read();
        assert_eq!(original.entries[0].name, "alpha");
        assert_eq!(original.entries[1].name, existing);
        let request = CreateRequest {
            parent: original.path,
            name: created.clone(),
        };
        create(request.clone(), CancellationToken::new())
            .unwrap()
            .validate(&request)
            .unwrap();
        assert!(root.path().join(&created).is_dir());
        assert!(read().entries.iter().any(|entry| entry.name == created));
    }

    #[test]
    fn trailing_separators_keep_the_same_directory_and_drive_root() {
        let root = tempfile::tempdir().unwrap();
        let expected = list(
            ListRequest { path: None },
            Some(root.path().into()),
            CancellationToken::new(),
        )
        .unwrap();
        for suffix in ["/", "//", "\\"] {
            let path = format!("{}{suffix}", expected.path);
            validate_path(&path).unwrap();
            let listing = list(
                ListRequest {
                    path: Some(path.clone()),
                },
                None,
                CancellationToken::new(),
            )
            .unwrap();
            assert_eq!(listing.path, expected.path);
            assert_eq!(listing.requested, Some(path));
        }
        assert_eq!(
            physical(Path::new("c:/"), &CancellationToken::new()).unwrap(),
            PathBuf::from("C:/")
        );
    }
    #[test]
    fn drive_paths_list_create_and_cancel_without_model_or_aliases() {
        let root = tempfile::tempdir().unwrap();
        for name in ["zebra", ".hidden", "中文", "Alpha"] {
            std::fs::create_dir(root.path().join(name)).unwrap();
        }
        let listing = list(
            ListRequest { path: None },
            Some(root.path().into()),
            CancellationToken::new(),
        )
        .unwrap();
        assert_eq!(
            listing
                .entries
                .iter()
                .map(|entry| entry.name.as_str())
                .collect::<Vec<_>>(),
            [".hidden", "Alpha", "zebra", "中文"]
        );
        assert!(listing.entries[0].hidden);
        assert!(!listing.path.contains('\\'));
        listing.validate(&ListRequest { path: None }).unwrap();
        assert!(listing.path.as_bytes()[0].is_ascii_uppercase());
        let request = CreateRequest {
            parent: listing.path.clone(),
            name: "created".into(),
        };
        let created = create(request.clone(), CancellationToken::new()).unwrap();
        created.validate(&request).unwrap();
        assert!(root.path().join("created").is_dir());
        assert!(create(request, CancellationToken::new()).is_err());
        for path in [
            "C:relative",
            "\\\\server\\share",
            "\\\\?\\C:\\",
            "C:/../escape",
        ] {
            assert!(
                list(
                    ListRequest {
                        path: Some(path.into())
                    },
                    None,
                    CancellationToken::new()
                )
                .is_err()
            );
        }
        let stop = CancellationToken::new();
        stop.cancel();
        assert_eq!(
            list(
                ListRequest {
                    path: Some(listing.path)
                },
                None,
                stop
            )
            .unwrap_err(),
            Failure::Cancelled
        );
    }
}
fn identity(directory: &Dir, path: &Path) -> Result<()> {
    let named = open_absolute_directory_no_follow(path).map_err(io)?;
    #[cfg(unix)]
    let same = {
        let owned = directory.dir_metadata().map_err(io)?;
        let named = named.dir_metadata().map_err(io)?;
        owned.dev() == named.dev() && owned.ino() == named.ino()
    };
    #[cfg(windows)]
    let same = rsi_counters::observe!(
        Verification,
        directory.version().map_err(io)?.identity == named.version().map_err(io)?.identity
    );
    if !same {
        return Err(Failure::Io {
            message: "directory changed; read it again".into(),
        });
    }
    Ok(())
}
#[allow(clippy::needless_pass_by_value)] // Own the cancellation token throughout the actual filesystem task.
pub(super) fn list(
    request: ListRequest,
    home: Option<PathBuf>,
    stop: CancellationToken,
) -> Result<Listing> {
    request.validate()?;
    let requested = request
        .path
        .as_deref()
        .map(Path::new)
        .or(home.as_deref())
        .ok_or(Failure::HomeUnavailable)?;
    let canonical = physical(requested, &stop)?;
    let path = path_text(&canonical)?;
    check(&stop)?;
    let directory = open_absolute_directory_no_follow(&canonical).map_err(io)?;
    let home = match &home {
        Some(home) if home.as_os_str() == requested.as_os_str() => Some(path.clone()),
        Some(home) => physical(home, &stop)
            .ok()
            .and_then(|path| path_text(&path).ok()),
        None => None,
    };
    check(&stop)?;
    let mut listing = Listing {
        requested: request.path,
        home,
        breadcrumbs: rsi_directory_picker_api::path_components(&path),
        path,
        entries: Vec::new(),
        truncated: false,
        unrepresentable: false,
    };
    let entries = window(&directory, &mut listing, &stop)?;
    identity(&directory, &canonical)?;
    let mut text = listing.requested.as_ref().map_or(0, String::len);
    let mut encoded = None;
    listing.entries.reserve_exact(entries.len());
    for (name, link) in entries {
        let symlink = link.is_some();
        let path = link.unwrap_or_else(|| {
            let mut path = String::with_capacity(listing.path.len() + 1 + name.len());
            path.push_str(&listing.path);
            if !path.ends_with('/') {
                path.push('/');
            }
            path.push_str(&name);
            path
        });
        let row = Entry {
            hidden: name.starts_with('.'),
            name,
            path,
            symlink,
        };
        if encoded.is_none() {
            text += row.name.len() + row.path.len();
            if text > GUARANTEED_LISTING_TEXT {
                encoded =
                    Some(measure_json(&listing, MAXIMUM_REPLY).map_err(|_| Failure::Invalid)?);
            }
        }
        if let Some(bytes) = &mut encoded {
            *bytes += usize::from(!listing.entries.is_empty())
                + measure_json(&row, MAXIMUM_REPLY).map_err(|_| Failure::Invalid)?;
            rsi_counters::observe!(Budgets);
            if *bytes > MAXIMUM_REPLY {
                listing.truncated = true;
                break;
            }
        }
        listing.entries.push(row);
    }
    Ok(listing)
}

fn window(
    directory: &Dir,
    listing: &mut Listing,
    stop: &CancellationToken,
) -> Result<BTreeMap<String, Option<String>>> {
    let mut entries = BTreeMap::<String, Option<String>>::new();
    let prefix = listing.path.len() + usize::from(!listing.path.ends_with('/'));
    check(stop)?;
    for entry in directory.entries().map_err(io)? {
        check(stop)?;
        let entry = entry.map_err(io)?;
        let kind = entry.file_type().map_err(io)?;
        if !(kind.is_dir() || cfg!(unix) && kind.is_symlink()) {
            continue;
        }
        let Ok(name) = entry.file_name().into_string() else {
            listing.unrepresentable = true;
            continue;
        };
        #[cfg(unix)]
        if rsi_counters::observe!(Budgets, name.len() > rsi_directory_picker_api::MAXIMUM_NAME) {
            listing.unrepresentable = true;
            continue;
        }
        #[cfg(windows)]
        if !entry.is_valid_component() {
            continue;
        }
        if kind.is_dir() && rsi_counters::observe!(Budgets, prefix + name.len() > MAXIMUM_PATH) {
            listing.unrepresentable = true;
            continue;
        }
        #[cfg(windows)]
        let link = None;
        #[cfg(unix)]
        let link = if kind.is_symlink() {
            let target = match physical(&Path::new(&listing.path).join(&name), stop) {
                Ok(path) if path.is_dir() => path,
                Err(Failure::Cancelled) => return Err(Failure::Cancelled),
                _ => continue,
            };
            let Ok(path) = path_text(&target) else {
                listing.unrepresentable = true;
                continue;
            };
            Some(path)
        } else {
            None
        };
        if entries.len() == MAXIMUM_ENTRIES
            && entries
                .last_key_value()
                .is_some_and(|(last, _)| name > *last)
        {
            listing.truncated = true;
            continue;
        }
        entries.insert(name, link);
        rsi_counters::observe!(Budgets);
        if entries.len() > MAXIMUM_ENTRIES {
            entries.pop_last();
            listing.truncated = true;
        }
    }
    check(stop)?;
    Ok(entries)
}
#[allow(clippy::needless_pass_by_value)] // Same task-owned cancellation lifetime as list.
pub(super) fn create(request: CreateRequest, stop: CancellationToken) -> Result<Created> {
    request.validate()?;
    let canonical = physical(Path::new(&request.parent), &stop)?;
    let parent = path_text(&canonical)?;
    let result = canonical.join(&request.name);
    let path = path_text(&result)?;
    check(&stop)?;
    let directory = open_absolute_directory_no_follow(&canonical).map_err(io)?;
    create_at(&directory, &canonical, &request.name, &stop)?;
    Ok(Created {
        requested_parent: request.parent,
        parent,
        name: request.name,
        path,
    })
}
fn create_at(
    directory: &Dir,
    canonical: &Path,
    name: &str,
    stop: &CancellationToken,
) -> Result<()> {
    check(stop)?;
    identity(directory, canonical)?;
    check(stop)?;
    let created = create_workspace_directory_no_follow(directory, std::ffi::OsStr::new(name))
        .map_err(|error| match error {
            rsi_files_native_fs::DirectoryCreationError::NotCreated(error) => io(error),
            rsi_files_native_fs::DirectoryCreationError::Created(_) => Failure::OutcomeUnknown,
        })?;
    // mkdir has succeeded. Subsequent failures cannot claim the operation was undone.
    check(stop)
        .and_then(|()| identity(directory, canonical))
        .and_then(|()| identity(&created, &canonical.join(name)))
        .map_err(|_| Failure::OutcomeUnknown)
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    #[cfg(target_os = "linux")]
    use std::os::unix::ffi::OsStringExt as _;
    use std::os::unix::fs::symlink;
    #[test]
    fn aliases_hidden_unicode_and_single_creation_return_physical_paths() {
        let root = tempfile::tempdir().unwrap();
        let root_path = root.path().canonicalize().unwrap();
        let physical = root_path.join("home");
        std::fs::create_dir(&physical).unwrap();
        for name in ["zebra", ".hidden", "中文", "Alpha"] {
            std::fs::create_dir(physical.join(name)).unwrap();
        }
        let alias = root_path.join("alias");
        symlink(&physical, &alias).unwrap();
        symlink(physical.join("Alpha"), physical.join("linked")).unwrap();
        std::fs::write(physical.join("ordinary-file"), b"fixture").unwrap();
        symlink("ordinary-file", physical.join("file-link")).unwrap();
        symlink("cycle", physical.join("cycle")).unwrap();
        #[cfg(target_os = "linux")]
        std::fs::create_dir(physical.join(std::ffi::OsString::from_vec(vec![255]))).unwrap();
        let listing = list(
            ListRequest { path: None },
            Some(alias.clone()),
            CancellationToken::new(),
        )
        .unwrap();
        assert_eq!(listing.path, physical.to_str().unwrap());
        assert_eq!(listing.home.as_deref(), physical.to_str());
        assert_eq!(listing.unrepresentable, cfg!(target_os = "linux"));
        assert!(!listing.truncated);
        assert_eq!(
            listing
                .entries
                .iter()
                .map(|entry| entry.name.as_str())
                .collect::<Vec<_>>(),
            [".hidden", "Alpha", "linked", "zebra", "中文"]
        );
        assert!(listing.entries[0].hidden);
        assert!(listing.entries[2].symlink);
        assert_eq!(
            listing.entries[2].path,
            physical.join("Alpha").to_str().unwrap()
        );
        let request = CreateRequest {
            parent: alias.to_str().unwrap().into(),
            name: "created".into(),
        };
        let created = create(request.clone(), CancellationToken::new()).unwrap();
        assert_eq!(created.path, physical.join("created").to_str().unwrap());
        assert!(create(request, CancellationToken::new()).is_err());
        for name in ["", ".", "..", "a/b", "a\\b", "nul\0x"] {
            assert!(
                create(
                    CreateRequest {
                        parent: physical.to_str().unwrap().into(),
                        name: name.into()
                    },
                    CancellationToken::new()
                )
                .is_err()
            );
        }
    }
    #[test]
    fn physical_target_bytes_truncate_a_long_directory_window() {
        let root = tempfile::tempdir().unwrap();
        let root_path = root.path().canonicalize().unwrap();
        let mut parent = root_path;
        // JSON escaping exceeds the reply budget without exceeding macOS PATH_MAX.
        for _ in 0..3 {
            parent.push("\u{1}".repeat(200));
            std::fs::create_dir(&parent).unwrap();
        }
        for index in 0..700 {
            std::fs::create_dir(parent.join(format!("entry-{index:04}"))).unwrap();
        }
        let listing = list(
            ListRequest {
                path: Some(parent.to_str().unwrap().into()),
            },
            None,
            CancellationToken::new(),
        )
        .unwrap();
        assert!(listing.truncated);
        assert!(listing.entries.len() < 700);
        let bytes = serde_json::to_vec(&listing).unwrap().len();
        assert!(bytes <= MAXIMUM_REPLY);
        let next = serde_json::to_vec(listing.entries.last().unwrap())
            .unwrap()
            .len()
            + 1;
        assert!(bytes + next > MAXIMUM_REPLY);
        assert_eq!(listing.entries.first().unwrap().name, "entry-0000");
    }
    #[test]
    fn enumeration_is_sorted_bounded_and_cancellation_and_parent_replacement_are_explicit() {
        let root = tempfile::tempdir().unwrap();
        let root_path = root.path().canonicalize().unwrap();
        let parent = root_path.join("parent");
        std::fs::create_dir(&parent).unwrap();
        for index in (0..1005).rev() {
            std::fs::create_dir(parent.join(format!("dir-{index:04}"))).unwrap();
        }
        let request = ListRequest {
            path: Some(parent.to_str().unwrap().into()),
        };
        let listing = list(request.clone(), None, CancellationToken::new()).unwrap();
        assert_eq!(listing.entries.len(), 1000);
        assert!(listing.truncated);
        assert_eq!(listing.entries.last().unwrap().name, "dir-0999");
        listing.validate(&request).unwrap();
        // Broken links sorting before the window must not displace selectable children.
        symlink("absent", parent.join("00-missing")).unwrap();
        symlink("dir-1004", parent.join("01-first")).unwrap();
        let linked = list(request.clone(), None, CancellationToken::new()).unwrap();
        linked.validate(&request).unwrap();
        assert_eq!(linked.entries.len(), MAXIMUM_ENTRIES);
        assert!(linked.entries[0].symlink);
        assert_eq!(
            linked.entries[0].path,
            parent.join("dir-1004").to_str().unwrap()
        );
        assert_eq!(linked.entries.last().unwrap().name, "dir-0998");
        let stop = CancellationToken::new();
        stop.cancel();
        assert_eq!(list(request, None, stop).unwrap_err(), Failure::Cancelled);
        let retained = open_absolute_directory_no_follow(&parent).unwrap();
        std::fs::rename(&parent, root_path.join("renamed")).unwrap();
        std::fs::create_dir(&parent).unwrap();
        assert!(
            create_at(
                &retained,
                &parent,
                "never-created",
                &CancellationToken::new()
            )
            .is_err()
        );
        assert!(!parent.join("never-created").exists());
        assert!(!root_path.join("renamed/never-created").exists());
    }
}
