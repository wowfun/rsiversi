//! Handle-relative, symlink-safe workspace file mutations under explicit Session write authority.
use crate::{
    CreateEntryKind, CreateFileRequest, DeleteEntryReceipt, DeleteEntryRequest,
    FileMutationReceipt, FilesMutationError, MAXIMUM_WRITE_FILE_BYTES, RenameEntryReceipt,
    RenameEntryRequest, WriteFileRequest,
    mutations::{
        validate_create_request, validate_delete_request, validate_rename_request,
        validate_write_request,
    },
};
use base64::Engine as _;
use rsi_files_native_fs::{
    Directory, DirectoryCreationError, EntryKind, create_relative_workspace_file_no_follow,
    create_workspace_directory_no_follow, file_stamp, is_link_rejection,
    open_absolute_directory_no_follow, open_relative_directory_no_follow,
    open_relative_file_no_follow, remove_child_tree_no_follow, stamp_version,
};
use std::{ffi::OsStr, io::Write as _, path::Path};
use tokio_util::sync::CancellationToken;

fn decode_bounded_base64(encoded: &str) -> std::result::Result<Vec<u8>, FilesMutationError> {
    rsi_counters::observe!(Encoding);
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(encoded.as_bytes())
        .map_err(|_| FilesMutationError::Invalid {
            message: "invalid base64 file content".into(),
        })?;
    rsi_counters::observe!(Budgets);
    if bytes.len() > MAXIMUM_WRITE_FILE_BYTES {
        return Err(FilesMutationError::TooLarge {
            maximum: MAXIMUM_WRITE_FILE_BYTES,
        });
    }
    Ok(bytes)
}

pub(crate) fn map_io_error(error: &std::io::Error) -> FilesMutationError {
    if is_link_rejection(error) {
        return FilesMutationError::SymlinkRejected;
    }
    match error.kind() {
        std::io::ErrorKind::NotFound => FilesMutationError::NotFound,
        std::io::ErrorKind::AlreadyExists => FilesMutationError::AlreadyExists,
        std::io::ErrorKind::DirectoryNotEmpty => FilesMutationError::DirectoryNotEmpty,
        std::io::ErrorKind::NotADirectory => FilesMutationError::NotDirectory,
        std::io::ErrorKind::IsADirectory => FilesMutationError::NotRegularFile,
        std::io::ErrorKind::InvalidInput => FilesMutationError::Invalid {
            message: error.to_string(),
        },
        _ => FilesMutationError::Io {
            message: error.kind().to_string(),
        },
    }
}

fn open_workspace_root(root: &Path) -> std::result::Result<Directory, FilesMutationError> {
    open_absolute_directory_no_follow(root).map_err(|error| map_io_error(&error))
}

fn entry_parts(path: &str) -> (&str, &str) {
    path.rsplit_once('/').unwrap_or(("", path))
}

fn sync_change(parent: &Directory) -> Result<(), FilesMutationError> {
    parent
        .sync_all()
        .map_err(|_| FilesMutationError::OutcomeUnknown)
}

fn published_version(file: &std::fs::File) -> Result<String, FilesMutationError> {
    let stamp = file_stamp(file).map_err(|_| FilesMutationError::OutcomeUnknown)?;
    Ok(stamp_version(&stamp))
}

fn create_folder(parent: &Directory, name: &str) -> Result<Directory, FilesMutationError> {
    let child = create_workspace_directory_no_follow(parent, OsStr::new(name)).map_err(
        |error| match error {
            DirectoryCreationError::NotCreated(error) => map_io_error(&error),
            DirectoryCreationError::Created(_) => FilesMutationError::OutcomeUnknown,
        },
    )?;
    sync_change(parent)?;
    Ok(child)
}

fn descend_parent_dir(
    mut current: Directory,
    parent: &str,
    create_parents: bool,
    cancel: &CancellationToken,
) -> std::result::Result<Directory, FilesMutationError> {
    if parent.is_empty() {
        return Ok(current);
    }
    for segment in parent.split('/') {
        if cancel.is_cancelled() {
            return Err(FilesMutationError::Cancelled);
        }
        current = match open_relative_directory_no_follow(&current, Path::new(segment)) {
            Ok(child) => child,
            Err(error) if is_link_rejection(&error) => {
                return Err(FilesMutationError::SymlinkRejected);
            }
            Err(error) if create_parents && error.kind() == std::io::ErrorKind::NotFound => {
                match create_folder(&current, segment) {
                    Ok(child) => child,
                    Err(FilesMutationError::AlreadyExists) => {
                        open_relative_directory_no_follow(&current, Path::new(segment))
                            .map_err(|error| map_io_error(&error))?
                    }
                    Err(error) => return Err(error),
                }
            }
            Err(error) => return Err(map_io_error(&error)),
        };
    }
    Ok(current)
}

struct StagedTempGuard<'a> {
    parent: &'a Directory,
    tmp_name: String,
    armed: bool,
}

impl Drop for StagedTempGuard<'_> {
    fn drop(&mut self) {
        if self.armed {
            let _ = self.parent.remove_child(Path::new(&self.tmp_name));
        }
    }
}

fn stage_file<'a>(
    parent: &'a Directory,
    content: &[u8],
    cancel: &CancellationToken,
) -> Result<StagedTempGuard<'a>, FilesMutationError> {
    let mut nonce = [0_u8; 16];
    getrandom::fill(&mut nonce).map_err(|_| FilesMutationError::Io {
        message: "entropy unavailable".into(),
    })?;
    // Windows cannot unlink this name until the write handle has dropped.
    let mut guard = StagedTempGuard {
        parent,
        tmp_name: format!(".rsi-tmp-{}", hex::encode(nonce)),
        armed: false,
    };
    let mut staged = create_relative_workspace_file_no_follow(parent, Path::new(&guard.tmp_name))
        .map_err(|error| map_io_error(&error))?;
    guard.armed = true;
    for chunk in content.chunks(128 * 1024) {
        if cancel.is_cancelled() {
            return Err(FilesMutationError::Cancelled);
        }
        staged
            .write_all(chunk)
            .map_err(|error| map_io_error(&error))?;
    }
    staged.sync_all().map_err(|error| map_io_error(&error))?;
    Ok(guard)
}

fn stage_and_publish_file(
    parent: &Directory,
    leaf: &str,
    content: &[u8],
    replace: bool,
    cancel: &CancellationToken,
) -> std::result::Result<String, FilesMutationError> {
    if cancel.is_cancelled() {
        return Err(FilesMutationError::Cancelled);
    }
    let mut guard = stage_file(parent, content, cancel)?;

    if cancel.is_cancelled() {
        return Err(FilesMutationError::Cancelled);
    }
    let moved = parent
        .move_workspace_child(
            Path::new(&guard.tmp_name),
            parent,
            Path::new(leaf),
            EntryKind::File,
            replace,
        )
        .map_err(|error| map_io_error(&error))?;
    guard.armed = false;
    sync_change(parent)?;
    published_version(&moved.expect("a regular-file move retains the file"))
}

pub(crate) fn execute_create(
    root_path: &Path,
    request: CreateFileRequest,
    cancel: &CancellationToken,
) -> std::result::Result<FileMutationReceipt, FilesMutationError> {
    validate_create_request(&request)?;
    let (parent_segments, leaf) = entry_parts(&request.path);
    let content = match &request.content_base64 {
        Some(encoded) => decode_bounded_base64(encoded)?,
        None => Vec::new(),
    };
    let root = open_workspace_root(root_path)?;
    let parent = descend_parent_dir(root, parent_segments, request.create_parents, cancel)?;
    match parent.child_kind(Path::new(leaf)) {
        Ok(EntryKind::Link) => return Err(FilesMutationError::SymlinkRejected),
        Ok(_) => return Err(FilesMutationError::AlreadyExists),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(map_io_error(&error)),
    }
    match request.kind {
        CreateEntryKind::Directory => {
            if cancel.is_cancelled() {
                return Err(FilesMutationError::Cancelled);
            }
            create_folder(&parent, leaf)?;
            Ok(FileMutationReceipt {
                path: request.path,
                kind: CreateEntryKind::Directory,
                version: None,
                bytes: 0,
            })
        }
        CreateEntryKind::File => {
            let version = stage_and_publish_file(&parent, leaf, &content, false, cancel)?;
            Ok(FileMutationReceipt {
                path: request.path,
                kind: CreateEntryKind::File,
                version: Some(version),
                bytes: content.len() as u64,
            })
        }
    }
}

pub(crate) fn execute_write(
    root_path: &Path,
    request: WriteFileRequest,
    cancel: &CancellationToken,
) -> std::result::Result<FileMutationReceipt, FilesMutationError> {
    validate_write_request(&request)?;
    let (parent_segments, leaf) = entry_parts(&request.path);
    let content = decode_bounded_base64(&request.content_base64)?;
    let root = open_workspace_root(root_path)?;
    let parent = descend_parent_dir(root, parent_segments, request.create_parents, cancel)?;
    match parent.child_kind(Path::new(leaf)) {
        Ok(EntryKind::Link) => return Err(FilesMutationError::SymlinkRejected),
        Ok(EntryKind::Directory | EntryKind::Other) => {
            return Err(FilesMutationError::NotRegularFile);
        }
        Ok(EntryKind::File) => {
            if let Some(expected) = &request.expected_version {
                let current_file = open_relative_file_no_follow(&parent, Path::new(leaf))
                    .map_err(|error| map_io_error(&error))?;
                let current_version = stamp_version(
                    &file_stamp(&current_file).map_err(|error| map_io_error(&error))?,
                );
                if &current_version != expected {
                    return Err(FilesMutationError::VersionMismatch {
                        current_version: Some(current_version),
                    });
                }
            }
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            if request.expected_version.is_some() {
                return Err(FilesMutationError::VersionMismatch {
                    current_version: None,
                });
            }
        }
        Err(error) => return Err(map_io_error(&error)),
    }
    let version = stage_and_publish_file(&parent, leaf, &content, true, cancel)?;
    Ok(FileMutationReceipt {
        path: request.path,
        kind: CreateEntryKind::File,
        version: Some(version),
        bytes: content.len() as u64,
    })
}

pub(crate) fn execute_rename(
    root_path: &Path,
    request: RenameEntryRequest,
    cancel: &CancellationToken,
) -> std::result::Result<RenameEntryReceipt, FilesMutationError> {
    validate_rename_request(&request)?;
    let (from_parents, from_leaf) = entry_parts(&request.from);
    let (to_parents, to_leaf) = entry_parts(&request.to);
    let root = open_workspace_root(root_path)?;
    let other_root = (from_parents != to_parents)
        .then(|| root.try_clone())
        .transpose()
        .map_err(|error| map_io_error(&error))?;
    let from_dir = descend_parent_dir(root, from_parents, false, cancel)?;
    let src_kind = match from_dir.child_kind(Path::new(from_leaf)) {
        Ok(EntryKind::Link) => return Err(FilesMutationError::SymlinkRejected),
        Ok(EntryKind::File) => EntryKind::File,
        Ok(EntryKind::Directory) => EntryKind::Directory,
        Ok(EntryKind::Other) => {
            return Err(FilesMutationError::Invalid {
                message: "only regular files and directories can be renamed".into(),
            });
        }
        Err(error) => return Err(map_io_error(&error)),
    };
    let destination = other_root
        .map(|dir| descend_parent_dir(dir, to_parents, false, cancel))
        .transpose()?;
    let to_dir = destination.as_ref().unwrap_or(&from_dir);
    if cancel.is_cancelled() {
        return Err(FilesMutationError::Cancelled);
    }
    let moved = from_dir
        .move_workspace_child(
            Path::new(from_leaf),
            to_dir,
            Path::new(to_leaf),
            src_kind,
            request.replace,
        )
        .map_err(|error| map_io_error(&error))?;
    sync_change(&from_dir)?;
    if let Some(parent) = destination {
        sync_change(&parent)?;
    }
    let (kind, version) = match moved {
        Some(file) => (CreateEntryKind::File, Some(published_version(&file)?)),
        None => (CreateEntryKind::Directory, None),
    };
    Ok(RenameEntryReceipt {
        from: request.from,
        to: request.to,
        kind,
        version,
    })
}

pub(crate) fn execute_delete(
    root_path: &Path,
    request: DeleteEntryRequest,
    cancel: &CancellationToken,
) -> std::result::Result<DeleteEntryReceipt, FilesMutationError> {
    validate_delete_request(&request)?;
    let (parent_segments, leaf) = entry_parts(&request.path);
    let root = open_workspace_root(root_path)?;
    let parent = descend_parent_dir(root, parent_segments, false, cancel)?;
    if cancel.is_cancelled() {
        return Err(FilesMutationError::Cancelled);
    }
    match parent.child_kind(Path::new(leaf)) {
        Ok(EntryKind::Link) => return Err(FilesMutationError::SymlinkRejected),
        Ok(EntryKind::File) => {
            parent
                .remove_child(Path::new(leaf))
                .map_err(|error| map_io_error(&error))?;
        }
        Ok(EntryKind::Directory) if request.recursive => {
            remove_child_tree_no_follow(&parent, OsStr::new(leaf))
                .map_err(|_| FilesMutationError::OutcomeUnknown)?;
        }
        Ok(EntryKind::Directory) => {
            parent
                .remove_empty_directory(Path::new(leaf))
                .map_err(|error| map_io_error(&error))?;
        }
        Ok(EntryKind::Other) => {
            return Err(FilesMutationError::Invalid {
                message: "only regular files and directories can be deleted".into(),
            });
        }
        Err(error) => return Err(map_io_error(&error)),
    }
    sync_change(&parent)?;
    Ok(DeleteEntryReceipt { path: request.path })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cancellation_at_the_first_write_removes_the_staged_file() {
        let tmp = tempfile::tempdir().unwrap();
        #[cfg(unix)]
        let root = &tmp.path().canonicalize().unwrap();
        #[cfg(windows)]
        let root = tmp.path();
        let parent = open_workspace_root(root).unwrap();
        let cancel = CancellationToken::new();
        cancel.cancel();
        assert!(matches!(
            stage_file(&parent, b"partial", &cancel),
            Err(FilesMutationError::Cancelled)
        ));
        assert!(std::fs::read_dir(root).unwrap().next().is_none());
    }

    #[test]
    fn rename_checks_the_destination_before_replacing_it() {
        let tmp = tempfile::tempdir().unwrap();
        #[cfg(unix)]
        let root = &tmp.path().canonicalize().unwrap();
        #[cfg(windows)]
        let root = tmp.path();
        std::fs::write(root.join("file"), b"unchanged").unwrap();
        std::fs::create_dir(root.join("folder")).unwrap();
        let rename = |from: &str, to: &str, replace| {
            execute_rename(
                root,
                RenameEntryRequest {
                    from: from.into(),
                    to: to.into(),
                    replace,
                },
                &CancellationToken::new(),
            )
        };
        assert_eq!(
            rename("file", "folder", false),
            Err(FilesMutationError::AlreadyExists)
        );
        assert_eq!(
            rename("file", "folder", true),
            Err(FilesMutationError::NotRegularFile)
        );
        assert_eq!(
            rename("folder", "file", true),
            Err(FilesMutationError::NotDirectory)
        );
        assert_eq!(std::fs::read(root.join("file")).unwrap(), b"unchanged");
        let moved = rename("folder", "moved", false).unwrap();
        assert_eq!(moved.kind, CreateEntryKind::Directory);
        assert!(moved.version.is_none());
        assert!(root.join("moved").is_dir());
    }

    #[test]
    fn a_failed_receipt_after_publication_cannot_report_a_rejection() {
        let tmp = tempfile::tempdir().unwrap();
        let stamp_source = tempfile::tempfile_in(tmp.path()).unwrap();
        assert!(published_version(&stamp_source).is_ok());
        #[cfg(unix)]
        assert_eq!(
            published_version(&std::fs::File::open(tmp.path()).unwrap()),
            Err(FilesMutationError::OutcomeUnknown)
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn rename_needs_directory_authority_without_content_read_access() {
        use std::os::unix::fs::PermissionsExt as _;
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap();
        let source = root.join("unreadable");
        std::fs::write(&source, b"moved").unwrap();
        let file = std::fs::File::open(&source).unwrap();
        std::fs::set_permissions(&source, std::fs::Permissions::from_mode(0o000)).unwrap();
        let receipt = execute_rename(
            &root,
            RenameEntryRequest {
                from: "unreadable".into(),
                to: "renamed".into(),
                replace: false,
            },
            &CancellationToken::new(),
        );
        assert!(!source.exists());
        assert!(root.join("renamed").exists());
        assert_eq!(
            receipt.unwrap().version,
            Some(stamp_version(&file_stamp(&file).unwrap()))
        );
    }

    #[test]
    fn create_workspace_directory_can_materialize_missing_parents_without_replacing_a_child() {
        let tmp = tempfile::tempdir().unwrap();
        #[cfg(unix)]
        let root = &tmp.path().canonicalize().unwrap();
        #[cfg(windows)]
        let root = tmp.path();
        let cancel = CancellationToken::new();
        let mut request = CreateFileRequest {
            path: "new/folder".into(),
            kind: CreateEntryKind::Directory,
            create_parents: false,
            content_base64: None,
        };
        assert_eq!(
            execute_create(root, request.clone(), &cancel),
            Err(FilesMutationError::NotFound)
        );
        assert!(!root.join("new").exists());
        request.create_parents = true;
        let receipt = execute_create(root, request.clone(), &cancel).unwrap();
        assert_eq!(receipt.kind, CreateEntryKind::Directory);
        assert!(root.join("new/folder").is_dir());
        assert_eq!(
            execute_create(root, request, &cancel),
            Err(FilesMutationError::AlreadyExists)
        );
    }
}
