//! Directory-handle filesystem operations without link traversal.
//! Unsafe code is confined to the Windows native syscall module.
#![deny(unsafe_code)]
#![warn(missing_docs)]
#![allow(clippy::missing_errors_doc)]

#[cfg(unix)]
mod unix;
#[cfg(unix)]
pub use unix::*;
#[cfg(windows)]
mod windows;
#[cfg(windows)]
pub use windows::*;

/// Portable metadata identity of an opened file or directory.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct FileStamp {
    /// Native length, an exact byte count for regular files.
    pub len: u64,
    /// Platform-native last-modified timestamp tuple (`(secs, nanos)` on Unix, `(100ns, 0)` on Windows).
    pub modified: (i64, i64),
    /// Platform-native metadata/status change timestamp tuple (`(secs, nanos)` on Unix, `(100ns, 0)` on Windows).
    pub changed: (i64, i64),
    /// Platform-native volume/device + inode/`FileID` bytes.
    pub file_id: [u8; 24],
}

/// Opaque version from the complete opened-file stamp.
pub fn stamp_version(stamp: &FileStamp) -> String {
    format!(
        "{:x}:{:x}:{:x}:{:x}:{:x}:{}",
        stamp.len,
        stamp.modified.0,
        stamp.modified.1,
        stamp.changed.0,
        stamp.changed.1,
        hex::encode(stamp.file_id)
    )
}

#[test]
fn same_length_files_with_distinct_subsecond_status_changes_have_distinct_versions() {
    let earlier = FileStamp {
        len: 4,
        modified: (100, 0),
        changed: (101, 20),
        file_id: [3; 24],
    };
    let later = FileStamp {
        changed: (101, 21),
        ..earlier
    };
    assert_ne!(stamp_version(&earlier), stamp_version(&later));
}

/// Closed entry classification; special native objects remain `Other`.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum EntryKind {
    /// A regular file.
    File,
    /// A directory.
    Directory,
    /// A symbolic link, without following its target.
    Link,
    /// A special object or unclassified native entry.
    Other,
}

impl EntryKind {
    /// Whether the entry is a regular file.
    pub fn is_file(self) -> bool {
        self == Self::File
    }

    /// Whether the entry is a directory.
    pub fn is_dir(self) -> bool {
        self == Self::Directory
    }

    /// Whether the entry is a symbolic link.
    pub fn is_symlink(self) -> bool {
        self == Self::Link
    }
}

fn check_move_destination(
    destination: std::io::Result<EntryKind>,
    source: EntryKind,
    replace: bool,
    link_error: i32,
) -> std::io::Result<()> {
    use std::io::{Error, ErrorKind};
    match destination {
        Ok(EntryKind::Link) => Err(Error::from_raw_os_error(link_error)),
        Ok(_) if !replace => Err(ErrorKind::AlreadyExists.into()),
        Ok(existing) if existing != source => Err(if source.is_file() {
            ErrorKind::IsADirectory
        } else {
            ErrorKind::NotADirectory
        }
        .into()),
        Err(error) if error.kind() != ErrorKind::NotFound => Err(error),
        _ => Ok(()),
    }
}

/// Whether an error happened before or after a directory was created.
#[derive(Debug)]
pub enum DirectoryCreationError {
    /// Native creation did not succeed; no new directory was created by this call.
    NotCreated(std::io::Error),
    /// Creation succeeded, but the resulting directory could not be verified safely.
    Created(std::io::Error),
}
impl std::fmt::Display for DirectoryCreationError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NotCreated(error) => write!(formatter, "{error}"),
            Self::Created(error) => write!(
                formatter,
                "directory created but verification failed: {error}"
            ),
        }
    }
}
impl std::error::Error for DirectoryCreationError {}

#[cfg(test)]
mod lookup_tests {
    use super::*;
    use std::path::Path;
    #[test]
    fn child_kind_is_exact_and_does_not_follow_links() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path();
        #[cfg(unix)]
        let path = &path.canonicalize().unwrap();
        let directory = open_absolute_directory_no_follow(path).unwrap();
        std::fs::write(root.path().join("file"), b"data").unwrap();
        std::fs::create_dir(root.path().join("directory")).unwrap();
        assert_eq!(
            directory.child_kind(Path::new("file")).unwrap(),
            EntryKind::File
        );
        assert_eq!(
            directory.child_kind(Path::new("directory")).unwrap(),
            EntryKind::Directory
        );
        assert_eq!(
            directory
                .child_kind(Path::new("missing"))
                .unwrap_err()
                .kind(),
            std::io::ErrorKind::NotFound
        );
        assert!(directory.child_kind(Path::new("../file")).is_err());
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink("file", root.path().join("link")).unwrap();
            assert_eq!(
                directory.child_kind(Path::new("link")).unwrap(),
                EntryKind::Link
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn retained_move_receipt_survives_reuse_of_the_destination_name() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().canonicalize().unwrap();
        let dir = open_absolute_directory_no_follow(&path).unwrap();
        std::fs::write(path.join("a"), b"first").unwrap();
        let moved = dir
            .move_workspace_child(Path::new("a"), &dir, Path::new("b"), EntryKind::File, false)
            .unwrap()
            .unwrap();
        std::fs::rename(path.join("b"), path.join("c")).unwrap();
        std::fs::write(path.join("b"), b"other").unwrap();
        let original = std::fs::File::open(path.join("c")).unwrap();
        let newer = std::fs::File::open(path.join("b")).unwrap();
        assert_eq!(file_stamp(&moved).unwrap(), file_stamp(&original).unwrap());
        assert_ne!(file_stamp(&moved).unwrap(), file_stamp(&newer).unwrap());
    }

    #[test]
    fn workspace_create_and_move_respect_replace_and_no_follow() {
        use std::io::Write as _;

        let root = tempfile::tempdir().unwrap();
        let path = root.path();
        #[cfg(unix)]
        let path = &path.canonicalize().unwrap();
        let dir = open_absolute_directory_no_follow(path).unwrap();
        let mut created =
            create_relative_workspace_file_no_follow(&dir, Path::new("alpha.txt")).unwrap();
        created.write_all(b"hello").unwrap();
        created.sync_all().unwrap();
        drop(created);

        assert_eq!(
            create_relative_workspace_file_no_follow(&dir, Path::new("alpha.txt"))
                .unwrap_err()
                .kind(),
            std::io::ErrorKind::AlreadyExists
        );

        let sub = create_directory_no_follow(&dir, std::ffi::OsStr::new("sub")).unwrap();
        let moved = dir
            .move_workspace_child(
                Path::new("alpha.txt"),
                &sub,
                Path::new("beta.txt"),
                EntryKind::File,
                false,
            )
            .unwrap()
            .unwrap();
        let observed = file_stamp(&moved).unwrap();
        drop(moved);
        assert_eq!(
            observed,
            file_stamp(&std::fs::File::open(path.join("sub/beta.txt")).unwrap()).unwrap()
        );
        assert_eq!(
            std::fs::read(root.path().join("sub/beta.txt")).unwrap(),
            b"hello"
        );
        assert!(!root.path().join("alpha.txt").exists());

        let mut second =
            create_relative_workspace_file_no_follow(&dir, Path::new("gamma.txt")).unwrap();
        second.write_all(b"next").unwrap();
        drop(second);
        assert_eq!(
            dir.move_workspace_child(
                Path::new("gamma.txt"),
                &sub,
                Path::new("beta.txt"),
                EntryKind::File,
                false,
            )
            .unwrap_err()
            .kind(),
            std::io::ErrorKind::AlreadyExists
        );
        dir.move_workspace_child(
            Path::new("gamma.txt"),
            &sub,
            Path::new("beta.txt"),
            EntryKind::File,
            true,
        )
        .unwrap()
        .unwrap();
        assert_eq!(
            std::fs::read(root.path().join("sub/beta.txt")).unwrap(),
            b"next"
        );

        #[cfg(unix)]
        {
            std::os::unix::fs::symlink("beta.txt", root.path().join("sub/sym.txt")).unwrap();
            let err = sub
                .move_workspace_child(
                    Path::new("sym.txt"),
                    &dir,
                    Path::new("escaped.txt"),
                    EntryKind::File,
                    false,
                )
                .unwrap_err();
            assert!(is_link_rejection(&err));
        }
    }
}
