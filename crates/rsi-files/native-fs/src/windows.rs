//! Windows directory capabilities; policy and durable paths stay with callers.
use crate::{DirectoryCreationError, EntryKind, FileStamp};
use std::{
    ffi::OsString,
    fs::File,
    io,
    path::{Path, PathBuf},
};

mod names;
#[allow(unsafe_code)]
mod native;

/// An owned no-follow directory capability, without path-based directory methods.
#[derive(Debug)]
pub struct Directory(File, u32);

/// Retains the directory identity and keeps it nonempty for the duration of the lease.
#[derive(Debug)]
pub struct NamespaceLease(std::sync::Arc<NamespacePin>);
#[derive(Debug)]
struct NamespacePin {
    directory: Directory,
    _anchor: File,
}
static NAMESPACE_PINS: std::sync::LazyLock<
    std::sync::Mutex<std::collections::HashMap<[u8; 24], std::sync::Weak<NamespacePin>>>,
> = std::sync::LazyLock::new(|| std::sync::Mutex::new(std::collections::HashMap::new()));
impl NamespaceLease {
    /// Borrow the pinned parent for relative operations without reopening its path.
    pub fn directory(&self) -> &Directory {
        &self.0.directory
    }

    /// Publish an admitted private child through this retained writable namespace.
    pub fn publish_child(
        &self,
        source: &Path,
        destination: &Path,
        kind: EntryKind,
        replace: bool,
    ) -> io::Result<()> {
        native::rename_child(
            &self.directory().0,
            &single_name(source)?,
            &single_name(destination)?,
            kind,
            replace,
        )
    }
    /// Hard-link a private staging file into this namespace without replacement.
    pub fn link_child(
        &self,
        source_parent: &Directory,
        source: &Path,
        destination: &Path,
    ) -> io::Result<()> {
        self.directory()
            .link_child(source_parent, source, destination)
    }
    /// Remove a single regular child through the retained namespace.
    pub fn remove_child(&self, name: &Path) -> io::Result<()> {
        native::remove_child(&self.directory().0, &single_name(name)?)
    }
    /// Flush this exact pinned writable directory without reopening a pathname.
    pub fn sync_all(&self) -> io::Result<()> {
        self.directory().0.sync_all()
    }
}

fn single_name(path: &Path) -> io::Result<Vec<u16>> {
    let mut names = names::relative(path)?;
    if names.len() != 1 {
        return Err(names::invalid("operation requires one component"));
    }
    Ok(names.remove(0))
}

/// Version observed on the retained handle; times are native 100 ns units.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FileVersion {
    /// Volume serial and 128-bit `FileID`, without reopening a path.
    pub identity: [u8; 24],
    /// Native file attributes.
    pub attributes: u32,
    /// End-of-file length.
    pub length: u64,
    /// Native count of hard links observed on the retained handle.
    pub link_count: u32,
    /// Last-write time.
    pub modified: i64,
    /// Metadata change time.
    pub changed: i64,
}

/// Read length and hard link count together from a retained file handle.
pub fn file_length_and_links(file: &File) -> io::Result<(u64, u32)> {
    native::length_and_links(file)
}

/// Capture identity and version directly from an already owned native file.
pub fn file_version(file: &File) -> io::Result<FileVersion> {
    native::version(file)
}

/// Capture the regular-file metadata identity directly from an already opened handle.
pub fn file_stamp(file: &File) -> io::Result<FileStamp> {
    let metadata = file.metadata()?;
    if !metadata.is_file() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "file stamp requires a regular file",
        ));
    }
    native::version(file).map(FileStamp::from)
}

impl From<FileVersion> for FileStamp {
    fn from(version: FileVersion) -> Self {
        Self {
            len: version.length,
            modified: (version.modified, 0),
            changed: (version.changed, 0),
            file_id: version.identity,
        }
    }
}

impl Directory {
    fn private_handle(&self) -> io::Result<&File> {
        native::check_persistent_acls_flags(self.1)?;
        Ok(&self.0)
    }

    // Only for a duplicate or a no-reparse descendant of this handle.
    fn same_volume(&self, file: File) -> Self {
        Self(file, self.1)
    }

    fn open_child(&self, name: &[u16]) -> io::Result<Self> {
        native::relative(&self.0, name, true).map(|file| self.same_volume(file))
    }

    /// Open or create one regular, singly linked child for read/write locking.
    pub fn open_lock_file(&self, name: &Path) -> io::Result<File> {
        native::open_lock_file(&self.0, &single_name(name)?)
    }

    /// Open or create a singly linked private lock and pin its parent without a guard file.
    /// Keep both handles alive. The file grants read and lock access, with permission
    /// to repair the current user's DACL. The directory handle excludes renames.
    pub fn open_pinned_private_lock_file(&self, name: &Path) -> io::Result<(File, Self)> {
        let file = native::private_lock_file(self, &single_name(name)?)?;
        let pinned = self.same_volume(native::pin_namespace(self)?);
        Ok((file, pinned))
    }

    /// Open or create one singly linked, private regular child for append-only writes.
    pub fn open_private_append_file(&self, name: &Path) -> io::Result<File> {
        native::private_append_file(self, &single_name(name)?)
    }

    /// Hard-link a private child through retained parents without replacement.
    pub fn link_child(
        &self,
        source_parent: &Directory,
        source: &Path,
        destination: &Path,
    ) -> io::Result<()> {
        native::link_child(
            self.private_handle()?,
            source_parent.private_handle()?,
            &single_name(source)?,
            &single_name(destination)?,
        )
    }

    /// Removes a link/reparse child itself, without acquiring its target.
    pub fn remove_link(&self, name: &Path) -> io::Result<()> {
        native::remove_link(&self.0, &single_name(name)?)
    }
    /// Rename a private regular file or directory through its retained parent.
    pub fn publish_child(
        &self,
        source: &Path,
        destination: &Path,
        kind: EntryKind,
        replace: bool,
    ) -> io::Result<()> {
        native::rename_in_directory(
            self.private_handle()?,
            &single_name(source)?,
            &single_name(destination)?,
            kind,
            replace,
        )
    }
    /// Atomically move one regular file or directory child from this retained directory handle to
    /// `destination_parent` without following reparse points or requiring private state ACLs.
    /// A file move returns its retained handle for metadata inspection. A directory move returns `None`.
    pub fn move_workspace_child(
        &self,
        source: &Path,
        destination_parent: &Self,
        destination: &Path,
        kind: EntryKind,
        replace: bool,
    ) -> io::Result<Option<File>> {
        native::move_workspace_child(
            &self.0,
            &single_name(source)?,
            &destination_parent.0,
            &single_name(destination)?,
            kind,
            replace,
        )
    }
    /// Classify exactly one child without following links or enumerating siblings.
    pub fn child_kind(&self, name: &Path) -> io::Result<EntryKind> {
        native::child_kind(&self.0, &single_name(name)?)
    }
    /// Removes one regular child without following links or reopening the parent.
    pub fn remove_child(&self, name: &Path) -> io::Result<()> {
        native::remove_child(&self.0, &single_name(name)?)
    }

    /// Removes one empty child directory; a retained namespace pin prevents removal.
    pub fn remove_empty_directory(&self, name: &Path) -> io::Result<()> {
        native::remove_empty_directory(&self.0, &single_name(name)?)
    }

    /// Verify the retained directory's exact `TokenUser` private policy without mutation.
    pub fn verify_private(&self) -> io::Result<()> {
        native::verify_private_directory(self)
    }

    /// Pin the namespace using an owner's existing private regular child.
    pub fn pin_namespace_with_existing_child(&self, name: &Path) -> io::Result<NamespaceLease> {
        let child = native::private_file(self, &single_name(name)?, false)?;
        self.pin_with_anchor(child).map(NamespaceLease)
    }

    fn pin_with_anchor(&self, child: File) -> io::Result<std::sync::Arc<NamespacePin>> {
        Ok(std::sync::Arc::new(NamespacePin {
            directory: self.same_volume(native::pin_namespace(self)?),
            _anchor: child,
        }))
    }

    /// Pin this same directory's namespace for path-based native consumers.
    pub fn pin_namespace(&self) -> io::Result<NamespaceLease> {
        native::verify_private_directory(self)?;
        let identity = native::identity(&self.0)?;
        let mut pins = NAMESPACE_PINS
            .lock()
            .map_err(|_| io::Error::other("namespace pin registry is poisoned"))?;
        pins.retain(|_, pin| pin.strong_count() != 0);
        if let Some(file) = pins.get(&identity).and_then(std::sync::Weak::upgrade) {
            return Ok(NamespaceLease(file));
        }
        if pins.len() == 4096 {
            return Err(io::Error::other("namespace pin capacity exhausted"));
        }
        drop(pins);
        let name: Vec<u16> = ".rsi-namespace-pin".encode_utf16().collect();
        let anchor = match native::private_file(self, &name, true) {
            Ok(file) => file,
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
                native::private_file(self, &name, false)?
            }
            Err(e) => return Err(e),
        };
        if anchor.metadata()?.len() != 0 {
            return Err(io::Error::other(
                "namespace guard must be an empty private regular file",
            ));
        }
        let file = self.pin_with_anchor(anchor)?;
        let mut pins = NAMESPACE_PINS
            .lock()
            .map_err(|_| io::Error::other("namespace pin registry is poisoned"))?;
        pins.retain(|_, pin| pin.strong_count() != 0);
        if let Some(existing) = pins.get(&identity).and_then(std::sync::Weak::upgrade) {
            drop(pins);
            return Ok(NamespaceLease(existing));
        }
        if pins.len() == 4096 {
            drop(pins);
            return Err(io::Error::other("namespace pin capacity exhausted"));
        }
        pins.insert(identity, std::sync::Arc::downgrade(&file));
        Ok(NamespaceLease(file))
    }
    /// Clone the same native authority without reopening its path.
    pub fn try_clone(&self) -> io::Result<Self> {
        self.0.try_clone().map(|file| self.same_volume(file))
    }

    /// Inspect the retained directory, without looking up its absolute name.
    pub fn dir_metadata(&self) -> io::Result<std::fs::Metadata> {
        self.0.metadata()
    }

    /// Observe the retained directory's native identity and metadata version.
    pub fn version(&self) -> io::Result<FileVersion> {
        native::version(&self.0)
    }

    /// Observe the retained directory without opening any children.
    pub fn stamp(&self) -> io::Result<FileStamp> {
        self.version().map(FileStamp::from)
    }

    /// Flush the exact directory through a writable relative reopen, never a path.
    pub fn sync_all(&self) -> io::Result<()> {
        let identity = self.version()?.identity;
        let pinned = NAMESPACE_PINS
            .lock()
            .map_err(|_| io::Error::other("namespace pin registry is poisoned"))?
            .get(&identity)
            .and_then(std::sync::Weak::upgrade);
        if let Some(file) = pinned {
            native::verify_private_directory(self)?;
            return file.directory.0.sync_all();
        }
        let writable = native::writable_relative(&self.0, &[], true)?;
        if native::identity(&self.0)? != native::identity(&writable)? {
            return Err(io::Error::other(
                "directory changed while reopening for synchronization",
            ));
        }
        writable.sync_all()
    }

    /// Enumerate the retained directory with an independent native cursor.
    pub fn entries(&self) -> io::Result<DirectoryEntries> {
        let file = native::relative(&self.0, &[], true)?;
        if native::identity(&self.0)? != native::identity(&file)? {
            return Err(io::Error::other("enumeration directory identity changed"));
        }
        Ok(DirectoryEntries {
            file,
            buffer: native::EnumerationBuffer::new(),
            ended: false,
        })
    }
}

/// A retained directory's independent iterator; callers bound and cancel iteration.
#[derive(Debug)]
pub struct DirectoryEntries {
    file: File,
    buffer: native::EnumerationBuffer,
    ended: bool,
}

impl Iterator for DirectoryEntries {
    type Item = io::Result<DirectoryEntry>;

    fn next(&mut self) -> Option<Self::Item> {
        if self.ended {
            return None;
        }
        match native::next_entry(&self.file, &mut self.buffer) {
            Ok(Some(entry)) => Some(Ok(entry)),
            Ok(None) => {
                self.ended = true;
                None
            }
            Err(error) => {
                self.ended = true;
                Some(Err(error))
            }
        }
    }
}

/// One name and kind observed through the retained enumeration authority.
#[derive(Debug)]
pub struct DirectoryEntry {
    units: Vec<u16>,
    kind: EntryKind,
}

impl DirectoryEntry {
    /// Native single-component name; it does not authorize an open by itself.
    pub fn file_name(&self) -> OsString {
        use std::os::windows::ffi::OsStringExt as _;
        OsString::from_wide(&self.units)
    }

    /// Whether the observed name is valid as a Windows child path component.
    pub fn is_valid_component(&self) -> bool {
        names::validate_component(&self.units).is_ok()
    }

    /// Return the kind captured during enumeration without further I/O or failure.
    /// The Result shape matches platforms that can fail while observing its type.
    pub fn file_type(&self) -> io::Result<EntryKind> {
        Ok(self.kind)
    }
}

/// Removes a single named subtree through retained handles, unlinking reparse
/// points themselves. An absent root child has already been removed.
pub fn remove_child_tree_no_follow(parent: &Directory, name: &std::ffi::OsStr) -> io::Result<()> {
    let path = Path::new(name);
    let kind = match parent.child_kind(path) {
        Ok(kind) => kind,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error),
    };
    let mut directories = Vec::new();
    let mut next = Some((name.to_owned(), kind));
    loop {
        let current = directories.last().map_or(parent, |(dir, _, _)| dir);
        if let Some((name, kind)) = next.take() {
            let path = Path::new(&name);
            match kind {
                EntryKind::Directory => {
                    let dir = current.open_child(&single_name(path)?)?;
                    let entries = dir.entries()?;
                    directories.push((dir, entries, name));
                }
                EntryKind::Link => current.remove_link(path)?,
                EntryKind::File => current.remove_child(path)?,
                EntryKind::Other => return Err(names::invalid("unsupported child object")),
            }
        }
        let Some((_, entries, _)) = directories.last_mut() else {
            return Ok(());
        };
        if let Some(entry) = entries.next().transpose()? {
            next = Some((entry.file_name(), entry.kind));
        } else if let Some((dir, entries, name)) = directories.pop() {
            drop((entries, dir));
            let parent = directories.last().map_or(parent, |(dir, _, _)| dir);
            parent.remove_empty_directory(Path::new(&name))?;
        }
    }
}

/// Validate the local Windows root spelling without granting directory authority.
/// No aliases or existence checks apply here, including when `allow_missing` is false.
pub fn resolve_absolute_root_alias(path: &Path, _allow_missing: bool) -> io::Result<PathBuf> {
    names::absolute(path)?;
    Ok(path.to_owned())
}

/// Validate the native absolute path grammar without I/O or directory authority.
pub fn validate_absolute_path(path: &Path) -> io::Result<()> {
    names::absolute(path).map(|_| ())
}

/// Acquire a directory without following any reparse component.
pub fn open_absolute_directory_no_follow(path: &Path) -> io::Result<Directory> {
    let (drive, components) = names::absolute(path)?;
    let mut directory = native::root(drive, false)?;
    for name in components {
        directory = directory.open_child(&name)?;
    }
    Ok(directory)
}

fn descend(parent: &Directory, directories: &[Vec<u16>]) -> io::Result<Option<Directory>> {
    let mut opened = None;
    for name in directories {
        opened = Some(opened.as_ref().unwrap_or(parent).open_child(name)?);
    }
    Ok(opened)
}

/// Descend from an owned directory; an empty path clones the native handle.
pub fn open_relative_directory_no_follow(parent: &Directory, path: &Path) -> io::Result<Directory> {
    match descend(parent, &names::relative(path)?)? {
        Some(opened) => Ok(opened),
        None => parent.try_clone(),
    }
}

fn with_file_parent(
    parent: &Directory,
    path: &Path,
    open: impl FnOnce(&Directory, &[u16]) -> io::Result<File>,
) -> io::Result<File> {
    let components = names::relative(path)?;
    let (name, parents) = components
        .split_last()
        .ok_or_else(|| names::invalid("file path has no name"))?;
    let opened = descend(parent, parents)?;
    open(opened.as_ref().unwrap_or(parent), name)
}

/// Open an exact relative regular-file name read-only, without reparse traversal.
pub fn open_relative_file_no_follow(parent: &Directory, path: &Path) -> io::Result<File> {
    with_file_parent(parent, path, |dir, name| {
        native::relative(&dir.0, name, false)
    })
}

/// Open a relative file read/write without following any reparse component.
pub fn open_relative_file_read_write_no_follow(
    parent: &Directory,
    path: &Path,
) -> io::Result<File> {
    with_file_parent(parent, path, |dir, name| {
        native::writable_relative(&dir.0, name, false)
    })
}

/// Create one private file atomically; failure may leave a created but unverified name.
pub fn create_relative_private_file_no_follow(parent: &Directory, path: &Path) -> io::Result<File> {
    with_file_parent(parent, path, |dir, name| {
        native::private_file(dir, name, true)
    })
}

/// Create one single-component workspace regular file exclusively without following links,
/// preserving inherited workspace permissions instead of applying private state ACLs.
pub fn create_relative_workspace_file_no_follow(
    parent: &Directory,
    path: &Path,
) -> io::Result<File> {
    let name = single_name(path)?;
    native::create_workspace_file(&parent.0, &name)
}

/// Open an existing read/write file only when its exact protected private policy matches.
pub fn open_relative_private_file_no_follow(parent: &Directory, path: &Path) -> io::Result<File> {
    with_file_parent(parent, path, |dir, name| {
        native::private_file(dir, name, false)
    })
}

/// Validate the private owner/DACL on an already opened file with `READ_CONTROL`.
pub fn verify_private_file(file: &File) -> io::Result<()> {
    native::verify_private(file)
}

/// Replace only a TokenUser-owned regular file's DACL after no-follow acquisition.
pub fn set_relative_private_file_permissions_no_follow(
    parent: &Directory,
    path: &Path,
) -> io::Result<File> {
    with_file_parent(parent, path, native::privatize_file)
}

/// Privatize only the selected TokenUser-owned directory, through retained parents.
pub fn set_private_directory_permissions_no_follow(path: &Path) -> io::Result<Directory> {
    let (drive, mut components) = names::absolute(path)?;
    let name = components
        .pop()
        .ok_or_else(|| names::invalid("cannot privatize a drive root"))?;
    let mut parent = native::root(drive, true)?;
    for component in components {
        parent = parent.open_child(&component)?;
    }
    native::privatize_directory(&parent, &name).map(|file| parent.same_volume(file))
}

/// Privatize one TokenUser-owned child without reopening its retained parent.
pub fn set_relative_private_directory_permissions_no_follow(
    parent: &Directory,
    name: &Path,
) -> io::Result<Directory> {
    native::privatize_directory(parent, &single_name(name)?).map(|file| parent.same_volume(file))
}

/// Flush an admitted no-follow local directory and report native failure.
pub fn sync_absolute_directory_no_follow(path: &Path) -> io::Result<()> {
    open_absolute_directory_no_follow(path)?.sync_all()
}

/// Whether a component open encountered a reparse point or a non-directory parent.
pub fn is_link_rejection(error: &io::Error) -> bool {
    matches!(
        error.raw_os_error(),
        Some(native::ERROR_REPARSE_POINT_ENCOUNTERED | native::ERROR_DIRECTORY)
    )
}

/// Acquire a no-follow root, creating only missing components with private descriptors.
/// Existing permissions are preserved. Invalid spelling fails before mutation;
/// an I/O failure can leave newly created parents for the caller to inspect.
pub fn create_absolute_directory_no_follow(path: &Path) -> io::Result<Directory> {
    create_absolute_directory(path, false)
}

/// Create missing private directories and flush each changed namespace through its handle.
/// Existing higher ancestors need no write access; a failed sync may leave a created prefix.
pub fn create_absolute_directory_and_sync_no_follow(path: &Path) -> io::Result<Directory> {
    create_absolute_directory(path, true)
}

fn create_absolute_directory(path: &Path, sync: bool) -> io::Result<Directory> {
    let (drive, components) = names::absolute(path)?;
    let mut directory = native::root(drive, true)?;
    for name in components {
        directory = match directory.open_child(&name) {
            Ok(child) => child,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                let (file, created) = create_or_open_directory(&directory, &name)?;
                let child = directory.same_volume(file);
                if sync && created {
                    child.sync_all()?;
                    directory.sync_all()?;
                }
                child
            }
            Err(error) => return Err(error),
        };
    }
    Ok(directory)
}

fn create_or_open_directory(parent: &Directory, name: &[u16]) -> io::Result<(File, bool)> {
    match native::create_directory(parent, name, true) {
        Ok(file) => Ok((file, true)),
        Err(DirectoryCreationError::NotCreated(error))
            if error.kind() == io::ErrorKind::AlreadyExists =>
        {
            // FILE_CREATE created no object. Acquire the current existing name
            // from the retained parent; this confers no private-creation receipt.
            native::relative(&parent.0, name, true).map(|file| (file, false))
        }
        Err(DirectoryCreationError::NotCreated(error) | DirectoryCreationError::Created(error)) => {
            Err(error)
        }
    }
}

/// Create one new private directory below the retained parent, without following links.
/// Existing targets are refused, and created-but-unverified errors remain distinct.
pub fn create_directory_no_follow(
    parent: &Directory,
    name: &std::ffi::OsStr,
) -> Result<Directory, DirectoryCreationError> {
    native::create_directory(parent, &creation_name(name)?, true)
        .map(|file| parent.same_volume(file))
}

/// Create one ordinary workspace directory with inherited permissions and no replacement.
pub fn create_workspace_directory_no_follow(
    parent: &Directory,
    name: &std::ffi::OsStr,
) -> Result<Directory, DirectoryCreationError> {
    native::create_directory(parent, &creation_name(name)?, false)
        .map(|file| parent.same_volume(file))
}

fn creation_name(name: &std::ffi::OsStr) -> Result<Vec<u16>, DirectoryCreationError> {
    use std::os::windows::ffi::OsStrExt as _;
    // Capture one unit beyond the limit to reject overlong input without a full scan.
    let units: Vec<_> = name
        .encode_wide()
        .take(names::MAX_COMPONENT_UNITS + 1)
        .collect();
    names::validate_component(&units).map_err(DirectoryCreationError::NotCreated)?;
    Ok(units)
}

#[cfg(test)]
mod tests;
