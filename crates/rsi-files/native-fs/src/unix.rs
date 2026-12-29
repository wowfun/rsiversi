//! Unix directory-handle mechanics.
use crate::{DirectoryCreationError, EntryKind, FileStamp};

use std::{
    fs::File,
    path::{Path, PathBuf},
};

/// Capture the regular-file metadata identity directly from an already opened handle.
pub fn file_stamp(file: &File) -> std::io::Result<FileStamp> {
    let metadata = file.metadata()?;
    if !metadata.is_file() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "file stamp requires a regular file",
        ));
    }
    Ok(metadata_stamp(&metadata))
}

/// Metadata-only reconciliation of an absolute name without following any links.
/// A failed check conveys no evidence of absence. Callers use ordinary confined
/// resolution on a mismatch or when the kernel does not support openat2.
#[cfg(target_os = "linux")]
pub fn named_stamp(path: &Path) -> std::io::Result<FileStamp> {
    use rustix::fs::{CWD, Mode, OFlags, ResolveFlags, openat, openat2};
    use rustix::io::Errno;
    validate_absolute_root(path)?;
    match openat2(
        CWD,
        path,
        OFlags::PATH | OFlags::CLOEXEC,
        Mode::empty(),
        ResolveFlags::NO_SYMLINKS,
    ) {
        Ok(handle) => return Ok(metadata_stamp(&File::from(handle).metadata()?)),
        Err(Errno::NOSYS | Errno::PERM | Errno::NAMETOOLONG) => {}
        Err(error) => return Err(error.into()),
    }
    let mut current = File::from(openat(
        CWD,
        "/",
        OFlags::PATH | OFlags::DIRECTORY | OFlags::CLOEXEC,
        Mode::empty(),
    )?);
    let mut metadata = current.metadata()?;
    for component in path.components().skip(1) {
        let next = File::from(openat(
            &current,
            Path::new(component.as_os_str()),
            OFlags::PATH | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::empty(),
        )?);
        let next_meta = next.metadata()?;
        if next_meta.file_type().is_symlink() {
            return Err(Errno::LOOP.into());
        }
        current = next;
        metadata = next_meta;
    }
    Ok(metadata_stamp(&metadata))
}

/// Allocate one non-blocking notification descriptor shared across a watched subtree.
#[cfg(target_os = "linux")]
pub fn init_subtree_signal() -> std::io::Result<std::os::fd::OwnedFd> {
    use rustix::fs::inotify::{self, CreateFlags};
    Ok(inotify::init(CreateFlags::NONBLOCK | CreateFlags::CLOEXEC)?)
}

#[cfg(target_os = "linux")]
fn arm_change_signal(
    signal: Option<std::os::fd::OwnedFd>,
    target: &File,
    events: rustix::fs::inotify::WatchFlags,
) -> std::io::Result<(std::os::fd::OwnedFd, i32)> {
    use rustix::fs::inotify::{self, CreateFlags, WatchFlags};
    use std::os::fd::AsRawFd as _;
    let signal = match signal {
        Some(existing) => existing,
        None => inotify::init(CreateFlags::NONBLOCK | CreateFlags::CLOEXEC)?,
    };
    // The descriptor stays borrowed through resolution. No workspace name is followed.
    let wd = inotify::add_watch(
        &signal,
        format!("/proc/self/fd/{}", target.as_raw_fd()),
        events
            | WatchFlags::ONESHOT
            | WatchFlags::DELETE_SELF
            | WatchFlags::MOVE_SELF
            | WatchFlags::ATTRIB,
    )?;
    Ok((signal, wd))
}

/// Arm one notification for a completed write or identity change on this open file,
/// reusing a caller-supplied disarmed notification descriptor when provided.
#[cfg(target_os = "linux")]
pub fn arm_file_change_signal(
    signal: Option<std::os::fd::OwnedFd>,
    file: &File,
) -> std::io::Result<(std::os::fd::OwnedFd, i32)> {
    use rustix::fs::inotify::WatchFlags;
    arm_change_signal(signal, file, WatchFlags::MODIFY | WatchFlags::CLOSE_WRITE)
}

/// Remove a previously armed watch and drain any queued kernel events synchronously
/// so the returned notification descriptor starts clean on its next reuse.
#[cfg(target_os = "linux")]
pub fn disarm_change_signal(
    signal: std::os::fd::OwnedFd,
    wd: i32,
) -> std::io::Result<std::os::fd::OwnedFd> {
    use rustix::{fs::inotify, io::Errno};
    match inotify::remove_watch(&signal, wd) {
        // A one-shot watch that already fired removes its kernel mark automatically.
        Ok(()) | Err(Errno::INVAL) => {}
        Err(err) => return Err(err.into()),
    }
    let mut scratch = [0_u8; 512];
    loop {
        match rustix::io::read(&signal, &mut scratch) {
            Ok(0) | Err(Errno::AGAIN) => break,
            Ok(_) | Err(Errno::INTR) => {}
            Err(err) => return Err(err.into()),
        }
    }
    Ok(signal)
}

/// Arm one notification for a completed write or identity change on this open file.
#[cfg(target_os = "linux")]
pub fn file_change_signal(file: &File) -> std::io::Result<std::os::fd::OwnedFd> {
    arm_file_change_signal(None, file).map(|(fd, _)| fd)
}

/// Project a stamp from an existing handle observation without another stat.
pub fn metadata_stamp(metadata: &std::fs::Metadata) -> FileStamp {
    use std::os::unix::fs::MetadataExt as _;
    let mut file_id = [0_u8; 24];
    file_id[..8].copy_from_slice(&metadata.dev().to_le_bytes());
    file_id[8..16].copy_from_slice(&metadata.ino().to_le_bytes());
    FileStamp {
        len: metadata.len(),
        modified: (metadata.mtime(), metadata.mtime_nsec()),
        changed: (metadata.ctime(), metadata.ctime_nsec()),
        file_id,
    }
}

/// An owned no-follow directory capability, without path-based directory methods.
#[derive(Debug)]
pub struct Directory(File);

impl Directory {
    /// Removes a symbolic link itself through retained parent authority.
    pub fn remove_link(&self, name: &Path) -> std::io::Result<()> {
        if self.child_kind(name)? != EntryKind::Link {
            return Err(std::io::Error::other("entry is not a link"));
        }
        self.remove_child(name)
    }
    /// Classify exactly one child without following links or enumerating siblings.
    pub fn child_kind(&self, name: &Path) -> std::io::Result<EntryKind> {
        single_name(name)?;
        let stat = rustix::fs::statat(self, name, rustix::fs::AtFlags::SYMLINK_NOFOLLOW)?;
        Ok(match rustix::fs::FileType::from_raw_mode(stat.st_mode) {
            rustix::fs::FileType::RegularFile => EntryKind::File,
            rustix::fs::FileType::Directory => EntryKind::Directory,
            rustix::fs::FileType::Symlink => EntryKind::Link,
            _ => EntryKind::Other,
        })
    }
    /// Open or create one regular, singly linked child for read/write locking.
    pub fn open_lock_file(&self, name: &Path) -> std::io::Result<File> {
        use rustix::fs::{Mode, OFlags, openat};
        use std::os::unix::fs::MetadataExt as _;

        single_name(name)?;
        let file = File::from(openat(
            self,
            name,
            OFlags::RDWR | OFlags::CREATE | OFlags::CLOEXEC | OFlags::NOFOLLOW | OFlags::NONBLOCK,
            Mode::RUSR | Mode::WUSR,
        )?);
        let metadata = file.metadata()?;
        if !metadata.is_file() || metadata.nlink() != 1 {
            return Err(std::io::Error::other("expected a singly linked lock file"));
        }
        Ok(file)
    }

    /// Clone the same native directory authority without reopening its path.
    pub fn try_clone(&self) -> std::io::Result<Self> {
        self.0.try_clone().map(Self)
    }

    /// Transfer the owned Unix handle to a consumer's handle-based operations.
    pub fn into_std_file(self) -> File {
        self.0
    }

    /// Inspect the retained directory, without looking up its absolute name.
    pub fn dir_metadata(&self) -> std::io::Result<std::fs::Metadata> {
        self.0.metadata()
    }

    /// Observe the retained directory without opening any children.
    pub fn stamp(&self) -> std::io::Result<FileStamp> {
        Ok(metadata_stamp(&self.dir_metadata()?))
    }

    /// Adopt an owned directory handle without reopening its name.
    /// The caller owns the original acquisition policy; this verifies object type.
    pub fn from_opened_file(file: File) -> std::io::Result<Self> {
        if !file.metadata()?.is_dir() {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "opened object is not a directory",
            ));
        }
        Ok(Self(file))
    }

    /// Arm one notification for a namespace or identity change on this directory,
    /// reusing a caller-supplied disarmed notification descriptor when provided.
    #[cfg(target_os = "linux")]
    pub fn arm_change_signal(
        &self,
        signal: Option<std::os::fd::OwnedFd>,
    ) -> std::io::Result<(std::os::fd::OwnedFd, i32)> {
        use rustix::fs::inotify::WatchFlags;
        arm_change_signal(
            signal,
            &self.0,
            WatchFlags::CREATE | WatchFlags::DELETE | WatchFlags::MOVED_FROM | WatchFlags::MOVED_TO,
        )
    }

    /// Arm one notification for a namespace or identity change on this directory.
    #[cfg(target_os = "linux")]
    pub fn change_signal(&self) -> std::io::Result<std::os::fd::OwnedFd> {
        self.arm_change_signal(None).map(|(fd, _)| fd)
    }

    /// Arm a single change signal for the distinct parents of relative inputs.
    /// The leaf may be absent. Every parent must resolve without links.
    #[cfg(target_os = "linux")]
    pub fn watch_parents<'a>(
        &self,
        inputs: impl Iterator<Item = &'a Path>,
    ) -> std::io::Result<std::os::fd::OwnedFd> {
        let signal = init_subtree_signal()?;
        let mut parents = std::collections::BTreeSet::new();
        for parent in inputs.filter_map(Path::parent) {
            if !parents.insert(parent) {
                continue;
            }
            if parent.as_os_str().is_empty() {
                self.watch_subtree_dir(&signal)?;
            } else {
                open_relative_directory_no_follow(self, parent)?.watch_subtree_dir(&signal)?;
            }
        }
        Ok(signal)
    }

    /// Enroll this retained directory into a shared subtree notification descriptor.
    #[cfg(target_os = "linux")]
    pub fn watch_subtree_dir(&self, signal: &std::os::fd::OwnedFd) -> std::io::Result<()> {
        use rustix::fs::inotify::{self, WatchFlags};
        use std::os::fd::AsRawFd as _;
        inotify::add_watch(
            signal,
            format!("/proc/self/fd/{}", self.0.as_raw_fd()),
            WatchFlags::CREATE
                | WatchFlags::DELETE
                | WatchFlags::MOVED_FROM
                | WatchFlags::MOVED_TO
                | WatchFlags::MODIFY
                | WatchFlags::CLOSE_WRITE
                | WatchFlags::ONESHOT
                | WatchFlags::DELETE_SELF
                | WatchFlags::MOVE_SELF
                | WatchFlags::ATTRIB,
        )?;
        Ok(())
    }

    /// Enumerate the retained directory; callers bound and cancel iteration.
    pub fn entries(&self) -> std::io::Result<DirectoryEntries> {
        cap_std::fs::Dir::from_std_file(self.0.try_clone()?)
            .entries()
            .map(DirectoryEntries)
    }
}

impl std::os::fd::AsFd for Directory {
    fn as_fd(&self) -> std::os::fd::BorrowedFd<'_> {
        self.0.as_fd()
    }
}

/// A retained directory's iterator; it never resolves the directory's absolute name.
#[derive(Debug)]
pub struct DirectoryEntries(cap_std::fs::ReadDir);

impl Iterator for DirectoryEntries {
    type Item = std::io::Result<DirectoryEntry>;

    fn next(&mut self) -> Option<Self::Item> {
        self.0.next().map(|entry| entry.map(DirectoryEntry))
    }
}

/// One entry observed through the retained enumeration authority.
#[derive(Debug)]
pub struct DirectoryEntry(cap_std::fs::DirEntry);

impl DirectoryEntry {
    /// The native single-component name; it does not authorize an open by itself.
    pub fn file_name(&self) -> std::ffi::OsString {
        self.0.file_name()
    }

    /// Classify the entry without following a link; an observation may fail under mutation.
    pub fn file_type(&self) -> std::io::Result<EntryKind> {
        let kind = self.0.file_type()?;
        Ok(if kind.is_file() {
            EntryKind::File
        } else if kind.is_dir() {
            EntryKind::Directory
        } else if kind.is_symlink() {
            EntryKind::Link
        } else {
            EntryKind::Other
        })
    }
}

/// Resolve only the caller-trusted first component below `/`, preserving the suffix.
/// This grants no directory authority; use no-follow acquisition on the result.
pub fn resolve_absolute_root_alias(path: &Path, allow_missing: bool) -> std::io::Result<PathBuf> {
    validate_absolute_root(path)?;
    let mut components = path.components();
    let _root = components.next();
    let Some(first) = components.next() else {
        return Ok(PathBuf::from("/"));
    };
    let logical_first = Path::new("/").join(first);
    let mut resolved = match std::fs::canonicalize(&logical_first) {
        Ok(path) => path,
        Err(error) if allow_missing && error.kind() == std::io::ErrorKind::NotFound => {
            logical_first
        }
        Err(error) => return Err(error),
    };
    validate_absolute_root(&resolved)?;
    resolved.extend(components);
    Ok(resolved)
}

fn validate_absolute_root(path: &Path) -> std::io::Result<()> {
    use std::path::Component;
    if !path.is_absolute()
        || path.as_os_str().as_encoded_bytes().contains(&0)
        || path
            .components()
            .any(|component| !matches!(component, Component::RootDir | Component::Normal(_)))
    {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "filesystem root is not absolute, normalized and NUL-free",
        ));
    }
    Ok(())
}

/// Acquire an absolute directory without following links in any component.
pub fn open_absolute_directory_no_follow(path: &Path) -> std::io::Result<Directory> {
    acquire_absolute_directory(path, false, false)
}

/// Acquire a root without links, creating missing private directory components.
/// Existing permissions are preserved; created permissions are 0700 subject to umask.
/// Invalid components fail before mutation. An I/O failure may leave created parents.
pub fn create_absolute_directory_no_follow(path: &Path) -> std::io::Result<Directory> {
    acquire_absolute_directory(path, true, false)
}

/// Create missing private directories and sync each changed namespace through its handle.
/// Existing permissions are preserved; a failed sync may leave a created prefix.
pub fn create_absolute_directory_and_sync_no_follow(path: &Path) -> std::io::Result<Directory> {
    acquire_absolute_directory(path, true, true)
}

/// Sync a caller-selected directory and its entire ancestor chain, including existing entries.
/// This path-based durability operation follows directory aliases and grants no root authority.
/// A failed sync stops the operation; the caller must not acknowledge durable publication.
pub fn sync_directory_ancestors(path: &Path) -> std::io::Result<()> {
    sync_ancestors(path, |ancestor| {
        Directory::from_opened_file(File::open(ancestor)?)?.sync_all()
    })
}

fn sync_ancestors(
    path: &Path,
    mut sync: impl FnMut(&Path) -> std::io::Result<()>,
) -> std::io::Result<()> {
    for ancestor in path.ancestors() {
        sync(if ancestor.as_os_str().is_empty() {
            Path::new(".")
        } else {
            ancestor
        })?;
    }
    Ok(())
}

fn acquire_absolute_directory(path: &Path, create: bool, sync: bool) -> std::io::Result<Directory> {
    use rustix::fs::{Mode, OFlags, mkdirat, openat};
    use rustix::io::Errno;

    validate_absolute_root(path)?;
    let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC | OFlags::NOFOLLOW;
    #[cfg(target_os = "linux")]
    match rustix::fs::openat2(
        rustix::fs::CWD,
        path,
        flags,
        Mode::empty(),
        rustix::fs::ResolveFlags::NO_SYMLINKS,
    ) {
        Ok(root) => return Ok(Directory(root.into())),
        Err(Errno::NOENT) if create => {}
        Err(Errno::NOSYS | Errno::NAMETOOLONG) => {}
        Err(error) => return Err(error.into()),
    }
    let root = openat(rustix::fs::CWD, "/", flags, Mode::empty())?;
    let mut directory = Directory(root.into());
    for component in path.components().skip(1) {
        let name = Path::new(component.as_os_str());
        directory = match open_relative_directory_no_follow(&directory, name) {
            Err(error) if create && error.kind() == std::io::ErrorKind::NotFound => {
                let created = match mkdirat(&directory, name, Mode::RUSR | Mode::WUSR | Mode::XUSR)
                {
                    Ok(()) => true,
                    Err(Errno::EXIST) => false,
                    Err(error) => return Err(error.into()),
                };
                let child = open_relative_directory_no_follow(&directory, name)?;
                if sync && created {
                    child.0.sync_all()?;
                    directory.0.sync_all()?;
                }
                child
            }
            result => result?,
        };
    }
    Ok(directory)
}

/// Descend from an owned directory; an empty path clones the handle.
pub fn open_relative_directory_no_follow(
    directory: &Directory,
    path: &Path,
) -> std::io::Result<Directory> {
    if path.as_os_str().is_empty() {
        return directory.try_clone();
    }
    open_relative(directory, path, rustix::fs::OFlags::DIRECTORY).map(Directory)
}

/// Open a relative path read-only and nonblocking; the caller checks its file type.
pub fn open_relative_file_no_follow(directory: &Directory, path: &Path) -> std::io::Result<File> {
    open_relative(directory, path, rustix::fs::OFlags::NONBLOCK)
}

fn open_relative(
    directory: &Directory,
    path: &Path,
    kind: rustix::fs::OFlags,
) -> std::io::Result<File> {
    use rustix::fs::{Mode, OFlags, openat};
    use std::path::Component;

    let invalid = || {
        std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "relative path requires normal components",
        )
    };
    let mut ancestors = path.components();
    let Some(Component::Normal(name)) = ancestors.next_back() else {
        return Err(invalid());
    };
    let flags = OFlags::RDONLY | OFlags::CLOEXEC | OFlags::NOFOLLOW;
    #[cfg(target_os = "linux")]
    if !ancestors.as_path().as_os_str().is_empty() {
        use rustix::{
            fs::{ResolveFlags, openat2},
            io::Errno,
        };
        // BENEATH prevents escape but still permits "sub/../file".
        if ancestors
            .clone()
            .any(|part| !matches!(part, Component::Normal(_)))
        {
            return Err(invalid());
        }
        match openat2(
            directory,
            path.components().as_path(),
            flags | kind,
            Mode::empty(),
            ResolveFlags::BENEATH | ResolveFlags::NO_SYMLINKS,
        ) {
            Ok(file) => return Ok(file.into()),
            Err(Errno::NOSYS | Errno::NAMETOOLONG) => {}
            Err(error) => return Err(error.into()),
        }
    }
    let mut current = None;
    for component in ancestors {
        let Component::Normal(part) = component else {
            return Err(invalid());
        };
        let next = openat(
            current.as_ref().unwrap_or(directory),
            Path::new(part),
            flags | OFlags::DIRECTORY,
            Mode::empty(),
        )?;
        current = Some(Directory(next.into()));
    }
    let parent = current.as_ref().unwrap_or(directory);
    Ok(openat(parent, Path::new(name), flags | kind, Mode::empty())?.into())
}

/// Whether a component open rejected a symlink or a non-directory parent.
pub fn is_link_rejection(error: &std::io::Error) -> bool {
    error
        .raw_os_error()
        .is_some_and(|code| code == libc::ELOOP || code == libc::ENOTDIR)
}

/// Workspace and private directories both start with owner-only access on Unix.
pub use create_directory_no_follow as create_workspace_directory_no_follow;

/// Creates exactly one directory under a retained parent and opens it without links.
/// An existing target is an error; no intermediate directory is created.
pub fn create_directory_no_follow(
    parent: &Directory,
    name: &std::ffi::OsStr,
) -> Result<Directory, DirectoryCreationError> {
    let path = Path::new(name);
    single_name(path).map_err(DirectoryCreationError::NotCreated)?;
    rustix::fs::mkdirat(
        parent,
        path,
        rustix::fs::Mode::RUSR | rustix::fs::Mode::WUSR | rustix::fs::Mode::XUSR,
    )
    .map_err(|error| DirectoryCreationError::NotCreated(error.into()))?;
    open_relative_directory_no_follow(parent, path).map_err(DirectoryCreationError::Created)
}

fn single_name(path: &Path) -> std::io::Result<()> {
    let name = path.as_os_str().as_encoded_bytes();
    if matches!(name, b"" | b"." | b"..") || name.iter().any(|b| matches!(b, 0 | b'/')) {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "operation requires one component",
        ));
    }
    Ok(())
}

/// Create one private regular staging file without following an existing name.
pub fn create_relative_private_file_no_follow(
    parent: &Directory,
    name: &Path,
) -> std::io::Result<File> {
    use rustix::fs::{Mode, OFlags, openat};
    single_name(name)?;
    Ok(openat(
        parent,
        name,
        OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::CLOEXEC | OFlags::NOFOLLOW,
        Mode::RUSR | Mode::WUSR,
    )?
    .into())
}

/// Create one single-component workspace regular file exclusively without following links,
/// inheriting ordinary process umask permissions instead of owner-only private mode.
pub fn create_relative_workspace_file_no_follow(
    parent: &Directory,
    name: &Path,
) -> std::io::Result<File> {
    use rustix::fs::{Mode, OFlags, openat};
    single_name(name)?;
    Ok(openat(
        parent,
        name,
        OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::CLOEXEC | OFlags::NOFOLLOW,
        Mode::RUSR | Mode::WUSR | Mode::RGRP | Mode::WGRP | Mode::ROTH | Mode::WOTH,
    )?
    .into())
}

impl Directory {
    /// Atomically rename one regular or directory child inside this retained directory handle.
    pub fn publish_child(
        &self,
        source: &Path,
        destination: &Path,
        kind: EntryKind,
        replace: bool,
    ) -> std::io::Result<()> {
        if !matches!(kind, EntryKind::File | EntryKind::Directory) {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "publication requires a regular file or directory",
            ));
        }
        single_name(source)?;
        single_name(destination)?;
        rustix::fs::renameat_with(
            self,
            source,
            self,
            destination,
            if replace {
                rustix::fs::RenameFlags::empty()
            } else {
                rustix::fs::RenameFlags::NOREPLACE
            },
        )
        .map_err(Into::into)
    }
    /// Atomically move one regular file or directory child from this retained directory handle to
    /// `destination_parent` without following symbolic links.
    /// A file move returns its retained handle for metadata inspection. A directory move returns `None`.
    pub fn move_workspace_child(
        &self,
        source: &Path,
        destination_parent: &Self,
        destination: &Path,
        kind: EntryKind,
        replace: bool,
    ) -> std::io::Result<Option<File>> {
        if !matches!(kind, EntryKind::File | EntryKind::Directory) {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "workspace move requires a regular file or directory",
            ));
        }
        single_name(source)?;
        single_name(destination)?;
        let moved = if kind == EntryKind::File {
            use rustix::fs::{Mode, OFlags, openat};
            #[cfg(target_os = "linux")]
            let access = OFlags::PATH;
            #[cfg(not(target_os = "linux"))]
            let access = OFlags::RDONLY | OFlags::NONBLOCK;
            let file = File::from(openat(
                self,
                source,
                access | OFlags::CLOEXEC | OFlags::NOFOLLOW,
                Mode::empty(),
            )?);
            let metadata = file.metadata()?;
            if metadata.is_symlink() {
                return Err(std::io::Error::from_raw_os_error(libc::ELOOP));
            }
            if !metadata.is_file() {
                return Err(std::io::Error::from(std::io::ErrorKind::InvalidInput));
            }
            Some(file)
        } else {
            match self.child_kind(source)? {
                EntryKind::Link => return Err(std::io::Error::from_raw_os_error(libc::ELOOP)),
                EntryKind::Directory => None,
                _ => return Err(std::io::Error::from(std::io::ErrorKind::InvalidInput)),
            }
        };
        crate::check_move_destination(
            destination_parent.child_kind(destination),
            kind,
            replace,
            libc::ELOOP,
        )?;
        rustix::fs::renameat_with(
            self,
            source,
            destination_parent,
            destination,
            if replace {
                rustix::fs::RenameFlags::empty()
            } else {
                rustix::fs::RenameFlags::NOREPLACE
            },
        )?;
        Ok(moved)
    }
    /// Publish a staging child through two retained parents, never replacing a destination.
    pub fn link_child(
        &self,
        source_parent: &Self,
        source: &Path,
        destination: &Path,
    ) -> std::io::Result<()> {
        single_name(source)?;
        single_name(destination)?;
        rustix::fs::linkat(
            source_parent,
            source,
            self,
            destination,
            rustix::fs::AtFlags::empty(),
        )
        .map_err(Into::into)
    }
    /// Remove one entry without traversing any component.
    pub fn remove_child(&self, name: &Path) -> std::io::Result<()> {
        single_name(name)?;
        rustix::fs::unlinkat(self, name, rustix::fs::AtFlags::empty()).map_err(Into::into)
    }
    /// Removes one empty directory without following links or reopening the parent.
    pub fn remove_empty_directory(&self, name: &Path) -> std::io::Result<()> {
        single_name(name)?;
        rustix::fs::unlinkat(self, name, rustix::fs::AtFlags::REMOVEDIR).map_err(Into::into)
    }
    /// Flush the parent entries of this retained directory through the root.
    /// Does not flush the directory's own contents or grant access to a parent.
    pub fn sync_parent_entries(&self) -> std::io::Result<()> {
        self.sync_parents_with(Self::sync_all)
    }

    fn sync_parents_with(
        &self,
        mut sync: impl FnMut(&Self) -> std::io::Result<()>,
    ) -> std::io::Result<()> {
        use rustix::fs::{Mode, OFlags, fstat, openat};
        let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC | OFlags::NOFOLLOW;
        let mut current = None;
        let mut child = fstat(self)?;
        loop {
            let parent =
                Self(openat(current.as_ref().unwrap_or(self), "..", flags, Mode::empty())?.into());
            let stat = fstat(&parent)?;
            if (stat.st_dev, stat.st_ino) == (child.st_dev, child.st_ino) {
                return Ok(());
            }
            sync(&parent)?;
            current = Some(parent);
            child = stat;
        }
    }

    /// Flush this retained directory without reopening its path.
    pub fn sync_all(&self) -> std::io::Result<()> {
        self.0.sync_all()
    }
}

/// Recursively removes one single-component child relative to a retained parent handle without
/// following links. Missing root entries return `Ok(())`.
pub fn remove_child_tree_no_follow(
    parent: impl std::os::fd::AsFd,
    name: &std::ffi::OsStr,
) -> std::io::Result<()> {
    let path = Path::new(name);
    single_name(path)?;
    if name.as_encoded_bytes().contains(&0) || name.as_encoded_bytes().contains(&b'/') {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "operation requires one component",
        ));
    }
    remove_child_tree_inner(parent.as_fd(), name)
}

fn remove_child_tree_inner(
    parent: std::os::fd::BorrowedFd<'_>,
    name: &std::ffi::OsStr,
) -> std::io::Result<()> {
    use rustix::fs::{AtFlags, FileType, Mode, OFlags};
    use std::os::fd::AsFd as _;
    use std::os::unix::ffi::OsStrExt as _;

    let stat = match rustix::fs::statat(parent, name, AtFlags::SYMLINK_NOFOLLOW) {
        Ok(stat) => stat,
        Err(rustix::io::Errno::NOENT) => return Ok(()),
        Err(error) => return Err(error.into()),
    };
    if FileType::from_raw_mode(stat.st_mode).is_dir() {
        let directory = rustix::fs::openat(
            parent,
            name,
            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::empty(),
        )
        .map(File::from)
        .map_err(std::io::Error::from)?;
        for entry in rustix::fs::Dir::read_from(&directory).map_err(std::io::Error::from)? {
            let entry = entry.map_err(std::io::Error::from)?;
            let bytes = entry.file_name().to_bytes();
            if matches!(bytes, b"." | b"..") {
                continue;
            }
            remove_child_tree_inner(directory.as_fd(), std::ffi::OsStr::from_bytes(bytes))?;
        }
        rustix::fs::unlinkat(parent, name, AtFlags::REMOVEDIR).map_err(Into::into)
    } else {
        rustix::fs::unlinkat(parent, name, AtFlags::empty()).map_err(Into::into)
    }
}

#[cfg(test)]
mod durability_tests {
    use super::*;

    #[test]
    fn retained_sync_visits_the_new_parents_after_a_move_and_retries_on_error() {
        use std::os::unix::fs::MetadataExt as _;
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap();
        let source = root.join("source");
        let retained = create_absolute_directory_no_follow(&source).unwrap();
        let parent = root.join("parent");
        std::fs::create_dir(&parent).unwrap();
        std::fs::rename(&source, parent.join("moved")).unwrap();
        std::fs::write(&source, b"replacement").unwrap();
        let mut calls = 0;
        let failed = retained.sync_parents_with(|_| {
            calls += 1;
            if calls == 2 {
                return Err(std::io::Error::other("injected"));
            }
            Ok(())
        });
        assert!(failed.is_err());
        assert_eq!(calls, 2);
        let mut seen = Vec::new();
        retained
            .sync_parents_with(|directory| {
                let metadata = directory.dir_metadata()?;
                seen.push((metadata.dev(), metadata.ino()));
                Ok(())
            })
            .unwrap();
        let expected: Vec<_> = parent
            .ancestors()
            .map(|p| {
                let metadata = p.metadata().unwrap();
                (metadata.dev(), metadata.ino())
            })
            .collect();
        assert_eq!(seen, expected);
        retained.sync_parent_entries().unwrap();
    }

    #[test]
    fn ancestor_sync_checks_directory_type_and_preserves_selected_aliases() {
        let temporary = tempfile::tempdir().unwrap();
        let root = temporary.path().canonicalize().unwrap();
        let directory = root.join("directory");
        std::fs::create_dir(&directory).unwrap();
        let alias = root.join("alias");
        std::os::unix::fs::symlink(&directory, &alias).unwrap();
        sync_directory_ancestors(&alias).unwrap();
        let file = root.join("file");
        std::fs::write(&file, b"unchanged").unwrap();
        assert_eq!(
            sync_directory_ancestors(&file).unwrap_err().kind(),
            std::io::ErrorKind::InvalidInput
        );
        assert_eq!(
            sync_directory_ancestors(&root.join("missing"))
                .unwrap_err()
                .kind(),
            std::io::ErrorKind::NotFound
        );
        assert_eq!(std::fs::read(&file).unwrap(), b"unchanged");
    }

    #[test]
    fn every_parent_entry_is_synced_and_failure_prevents_success() {
        let mut observed = Vec::new();
        sync_ancestors(Path::new("/existing/new/inner"), |path| {
            observed.push(path.to_owned());
            Ok(())
        })
        .unwrap();
        assert_eq!(
            observed,
            ["/existing/new/inner", "/existing/new", "/existing", "/"]
                .map(std::path::PathBuf::from)
        );
        let error = sync_ancestors(Path::new("/existing/new/inner"), |path| {
            if path == Path::new("/existing") {
                Err(std::io::Error::other("ancestor sync failed"))
            } else {
                Ok(())
            }
        })
        .unwrap_err();
        assert_eq!(error.to_string(), "ancestor sync failed");
        observed.clear();
        sync_ancestors(Path::new("new/inner"), |path| {
            observed.push(path.to_owned());
            Ok(())
        })
        .unwrap();
        assert_eq!(
            observed,
            ["new/inner", "new", "."].map(std::path::PathBuf::from)
        );
    }

    #[test]
    fn remove_child_tree_no_follow_unlinks_links_without_touching_targets() {
        let temporary = tempfile::tempdir().unwrap();
        let root = temporary.path().canonicalize().unwrap();
        let outside = root.join("outside");
        std::fs::create_dir(&outside).unwrap();
        let kept_file = outside.join("kept.txt");
        std::fs::write(&kept_file, b"keep").unwrap();

        let stage = root.join("stage");
        std::fs::create_dir_all(stage.join("nested")).unwrap();
        std::fs::write(stage.join("nested/file.txt"), b"temp").unwrap();
        std::os::unix::fs::symlink(&outside, stage.join("dir_link")).unwrap();
        std::os::unix::fs::symlink(&kept_file, stage.join("file_link")).unwrap();

        let parent = open_absolute_directory_no_follow(&root).unwrap();
        assert_eq!(
            remove_child_tree_no_follow(&parent, std::ffi::OsStr::new(".."))
                .unwrap_err()
                .kind(),
            std::io::ErrorKind::InvalidInput
        );
        assert_eq!(
            remove_child_tree_no_follow(&parent, std::ffi::OsStr::new("stage/nested"))
                .unwrap_err()
                .kind(),
            std::io::ErrorKind::InvalidInput
        );

        remove_child_tree_no_follow(&parent, std::ffi::OsStr::new("stage")).unwrap();
        assert!(!stage.exists());
        assert_eq!(std::fs::read(&kept_file).unwrap(), b"keep");
        remove_child_tree_no_follow(&parent, std::ffi::OsStr::new("stage")).unwrap();
    }
}
