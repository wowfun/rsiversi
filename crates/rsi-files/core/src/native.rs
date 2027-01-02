use super::check;
use rsi_files_native_fs::{
    Directory as Dir, open_absolute_directory_no_follow, open_relative_directory_no_follow,
    open_relative_file_no_follow,
};
use rsi_files_protocol::{
    DirectoryEntry, DirectoryPage, FileKind, FilePage, FilesBinding, FilesError,
    MAXIMUM_DIRECTORY_ENTRIES, MAXIMUM_DIRECTORY_NAME_BYTES, MAXIMUM_DIRECTORY_PAGE_BYTES,
    RelativePath, Result,
};
use rsi_files_protocol::{FileToken, OpenedFile};
#[cfg(unix)]
use std::os::unix::{
    ffi::OsStrExt as _,
    fs::{FileExt as _, MetadataExt as _},
};
#[cfg(windows)]
use std::os::windows::fs::FileExt as _;
use std::{fs::File, path::Path};
use tokio_util::sync::CancellationToken;

#[cfg(windows)]
type Version = rsi_files_native_fs::FileVersion;
#[cfg(unix)]
#[derive(Debug, Eq, PartialEq)]
struct Version {
    mode: u32,
    stamp: rsi_files_native_fs::FileStamp,
}
#[cfg(unix)]
impl From<std::fs::Metadata> for Version {
    fn from(value: std::fs::Metadata) -> Self {
        Self {
            mode: value.mode(),
            stamp: rsi_files_native_fs::metadata_stamp(&value),
        }
    }
}
fn stamp(version: &Version) -> rsi_files_native_fs::FileStamp {
    #[cfg(unix)]
    {
        version.stamp
    }
    #[cfg(windows)]
    {
        version.clone().into()
    }
}

fn directory_version(directory: &Dir) -> Result<Version> {
    #[cfg(unix)]
    {
        Ok(directory.dir_metadata().map_err(io)?.into())
    }
    #[cfg(windows)]
    {
        directory.version().map_err(io)
    }
}
fn file_version(file: &File) -> Result<Version> {
    #[cfg(unix)]
    {
        let metadata = file.metadata().map_err(io)?;
        if !metadata.is_file() {
            return Err(FilesError::Invalid);
        }
        Ok(metadata.into())
    }
    #[cfg(windows)]
    {
        rsi_files_native_fs::file_version(file).map_err(io)
    }
}
#[cfg_attr(unix, allow(clippy::unnecessary_wraps))] // The shared Windows boundary is fallible.
fn native(path: &RelativePath) -> Result<&Path> {
    #[cfg(unix)]
    {
        Ok(Path::new(std::ffi::OsStr::from_bytes(path.as_bytes())))
    }
    #[cfg(windows)]
    {
        let text = std::str::from_utf8(path.as_bytes()).map_err(|_| FilesError::Invalid)?;
        if text.contains(['\\', ':']) {
            return Err(FilesError::Invalid);
        }
        Ok(Path::new(text))
    }
}
#[cfg_attr(unix, allow(clippy::unnecessary_wraps))] // Windows names may not be UTF-8.
fn name_bytes(name: &std::ffi::OsStr) -> Result<&[u8]> {
    #[cfg(unix)]
    {
        Ok(name.as_bytes())
    }
    #[cfg(windows)]
    {
        Ok(name.to_str().ok_or(FilesError::Invalid)?.as_bytes())
    }
}
fn executable(version: &Version) -> bool {
    #[cfg(unix)]
    {
        version.mode & 0o111 != 0
    }
    #[cfg(windows)]
    {
        let _ = version;
        false
    }
}
// map_err transfers ownership of the native error at this boundary.
#[allow(clippy::needless_pass_by_value)]
fn io(error: std::io::Error) -> FilesError {
    match error.kind() {
        std::io::ErrorKind::NotFound => FilesError::Unavailable,
        _ => FilesError::Io,
    }
}
#[allow(clippy::needless_pass_by_value)]
fn relative_open_error(error: std::io::Error) -> FilesError {
    if error.kind() == std::io::ErrorKind::NotFound {
        FilesError::Missing
    } else {
        io(error)
    }
}
#[derive(Debug)]
struct Entry {
    name: RelativePath,
    kind: Option<FileKind>,
}
#[derive(Debug)]
enum Object {
    File(File),
    // The root directory is already pinned by Resource.
    Directory(Option<Dir>, Vec<Entry>),
}
#[derive(Debug)]
pub(super) struct Resource {
    root: Dir,
    path: RelativePath,
    version: Version,
    object: Object,
}
pub(super) fn open(
    binding: &FilesBinding,
    path: RelativePath,
    kind: FileKind,
    cancellation: &CancellationToken,
) -> Result<Resource> {
    check(cancellation)?;
    let resource = open_at(binding.workspace(), path, kind, cancellation)?;
    resource.verify(cancellation)?;
    Ok(resource)
}
fn open_at(
    root: &std::path::Path,
    path: RelativePath,
    kind: FileKind,
    cancellation: &CancellationToken,
) -> Result<Resource> {
    let root = open_absolute_directory_no_follow(root).map_err(io)?;
    let (object, version) = match kind {
        FileKind::File => {
            let file =
                open_relative_file_no_follow(&root, native(&path)?).map_err(relative_open_error)?;
            #[cfg(windows)]
            if !file.metadata().map_err(io)?.is_file() {
                return Err(FilesError::Invalid);
            }
            let version = file_version(&file)?;
            (Object::File(file), version)
        }
        FileKind::Directory => {
            let child = if path.as_bytes().is_empty() {
                None
            } else {
                Some(
                    open_relative_directory_no_follow(&root, native(&path)?)
                        .map_err(relative_open_error)?,
                )
            };
            let directory = child.as_ref().unwrap_or(&root);
            let version = directory_version(directory)?;
            let mut entries = Vec::new();
            let mut bytes = 0_usize;
            for entry in directory.entries().map_err(io)? {
                check(cancellation)?;
                let entry = entry.map_err(io)?;
                let name = entry.file_name();
                #[cfg(unix)]
                let name = name.into_encoded_bytes();
                #[cfg(windows)]
                let name = name
                    .into_string()
                    .map_err(|_| FilesError::Invalid)?
                    .into_bytes();
                bytes = bytes.checked_add(name.len()).ok_or(FilesError::Capacity)?;
                if entries.len() == MAXIMUM_DIRECTORY_ENTRIES
                    || bytes > MAXIMUM_DIRECTORY_NAME_BYTES
                {
                    return Err(FilesError::Capacity);
                }
                let name = path.entry_name(name)?;
                let kind = entry.file_type().map_err(io)?;
                let kind = if kind.is_file() {
                    Some(FileKind::File)
                } else if kind.is_dir() {
                    Some(FileKind::Directory)
                } else {
                    None
                };
                entries.push(Entry { name, kind });
            }
            entries.sort_by(|a, b| a.name.cmp(&b.name));
            (Object::Directory(child, entries), version)
        }
    };
    let resource = Resource {
        root,
        path,
        version,
        object,
    };
    check(cancellation)?;
    Ok(resource)
}

pub(super) fn read_path(
    request: &rsi_files_protocol::PathRead,
    cancellation: &CancellationToken,
) -> Result<rsi_files_protocol::PathPage> {
    use rsi_files_protocol::{PathPage, ReadPage};
    let (resolved, resource) =
        resolve(request.cwd(), request.path(), request.kind(), cancellation)?;
    let page = match request.kind() {
        FileKind::File => {
            ReadPage::File(resource.read_page(request.offset(), request.maximum(), cancellation)?)
        }
        FileKind::Directory => ReadPage::Directory(resource.list(
            usize::try_from(request.offset()).expect("validated directory offset fits usize"),
            request.maximum(),
            cancellation,
        )?),
    };
    Ok(PathPage {
        path: resolved,
        page,
    })
}

fn resolve(
    cwd: &std::path::Path,
    input: &rsi_files_protocol::ReadPath,
    kind: FileKind,
    cancellation: &CancellationToken,
) -> Result<(rsi_files_protocol::ReadPath, Resource)> {
    use rsi_files_protocol::ReadPath;
    check(cancellation)?;
    if !cwd.is_absolute() {
        return Err(FilesError::Invalid);
    }
    #[cfg(unix)]
    let path = Path::new(std::ffi::OsStr::from_bytes(input.as_bytes()));
    #[cfg(windows)]
    let path = Path::new(std::str::from_utf8(input.as_bytes()).map_err(|_| FilesError::Invalid)?);
    // Resolve once on the execution host. Subsequent I/O uses retained handles.
    let path = rsi_workspace_path::canonical_native_path(
        std::fs::canonicalize(cwd.join(path)).map_err(relative_open_error)?,
    );
    check(cancellation)?;
    let resolved = ReadPath::new(name_bytes(path.as_os_str())?)?;
    let (root, relative) = match kind {
        FileKind::File => (
            path.parent().ok_or(FilesError::Invalid)?,
            RelativePath::new(name_bytes(path.file_name().ok_or(FilesError::Invalid)?)?)?,
        ),
        FileKind::Directory => (path.as_path(), RelativePath::default()),
    };
    Ok((resolved, open_at(root, relative, kind, cancellation)?))
}
pub(super) fn presence(
    binding: &FilesBinding,
    query: &rsi_files_protocol::PresenceQuery,
    stop: &CancellationToken,
) -> Result<Vec<rsi_files_protocol::PathPresence>> {
    use rsi_files_native_fs::EntryKind;
    use rsi_files_protocol::PathPresence;
    use std::io::ErrorKind;
    let root = open_absolute_directory_no_follow(binding.workspace()).map_err(io)?;
    query
        .paths()
        .iter()
        .map(|name| {
            check(stop)?;
            let path = native(name)?;
            let leaf = Path::new(path.file_name().ok_or(FilesError::Invalid)?);
            let kind = if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
                open_relative_directory_no_follow(&root, parent)
                    .and_then(|dir| dir.child_kind(leaf))
            } else {
                root.child_kind(leaf)
            };
            Ok(match kind {
                Ok(EntryKind::File) => PathPresence::File,
                Ok(EntryKind::Directory) => PathPresence::Directory,
                Err(error)
                    if matches!(error.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) =>
                {
                    PathPresence::Absent
                }
                _ => PathPresence::Unavailable,
            })
        })
        .collect()
}
pub(super) fn stat_workspace_file(
    binding: &FilesBinding,
    path: RelativePath,
    stop: &CancellationToken,
) -> Result<(rsi_files_protocol::FileStamp, bool)> {
    let resource = open_at(binding.workspace(), path, FileKind::File, stop)?;
    Ok((stamp(&resource.version), executable(&resource.version)))
}
pub(super) fn read_workspace_file(
    binding: &FilesBinding,
    path: RelativePath,
    maximum: usize,
    cancellation: &CancellationToken,
) -> Result<rsi_files_protocol::WorkspaceFile> {
    if maximum > rsi_files_protocol::MAXIMUM_FILE_BODY_BYTES {
        return Err(FilesError::Invalid);
    }
    let resource = open_at(binding.workspace(), path, FileKind::File, cancellation)?;
    Ok(rsi_files_protocol::WorkspaceFile {
        bytes: resource.body(maximum, cancellation)?,
        stamp: Some(stamp(&resource.version)),
        executable: executable(&resource.version),
    })
}
pub(super) fn read_host_file(
    binding: &FilesBinding,
    path: &rsi_files_protocol::ReadPath,
    maximum: usize,
    cancellation: &CancellationToken,
) -> Result<Vec<u8>> {
    if !(1..=rsi_files_protocol::MAXIMUM_FILE_BODY_BYTES).contains(&maximum) {
        return Err(FilesError::Invalid);
    }
    let (_, resource) = resolve(binding.workspace(), path, FileKind::File, cancellation)?;
    resource.body(maximum, cancellation)
}
impl Resource {
    fn body(&self, maximum: usize, cancellation: &CancellationToken) -> Result<Vec<u8>> {
        if self.length() > maximum as u64 {
            return Err(FilesError::Capacity);
        }
        self.read_bytes(0, maximum, cancellation)
    }
    pub(super) fn describe(&self, token: FileToken) -> OpenedFile {
        OpenedFile {
            path: self.path.clone(),
            token,
            kind: match self.object {
                Object::File(_) => FileKind::File,
                Object::Directory(..) => FileKind::Directory,
            },
            length: self.length(),
            version: matches!(self.object, Object::File(_))
                .then(|| rsi_files_native_fs::stamp_version(&stamp(&self.version))),
            executable: matches!(self.object, Object::File(_)) && executable(&self.version),
        }
    }
    pub(super) fn length(&self) -> u64 {
        match &self.object {
            Object::File(_) => stamp(&self.version).len,
            Object::Directory(_, entries) => entries.len() as u64,
        }
    }
    fn verify(&self, cancellation: &CancellationToken) -> Result<()> {
        check(cancellation)?;
        let verify_version = |version| {
            if self.version == version {
                Ok(())
            } else {
                Err(FilesError::Changed)
            }
        };
        match &self.object {
            Object::File(file) => {
                verify_version(file_version(file)?)?;
                let named = open_relative_file_no_follow(&self.root, native(&self.path)?)
                    .map_err(|_| FilesError::Changed)?;
                verify_version(file_version(&named).map_err(|_| FilesError::Changed)?)?;
            }
            Object::Directory(None, _) => verify_version(directory_version(&self.root)?)?,
            Object::Directory(Some(directory), _) => {
                verify_version(directory_version(directory)?)?;
                let named = open_relative_directory_no_follow(&self.root, native(&self.path)?)
                    .map_err(|_| FilesError::Changed)?;
                verify_version(directory_version(&named)?)?;
            }
        }
        check(cancellation)
    }
    pub(super) fn read(
        &self,
        offset: u64,
        maximum: usize,
        cancellation: &CancellationToken,
    ) -> Result<FilePage> {
        self.verify(cancellation)?;
        self.read_page(offset, maximum, cancellation)
    }
    fn read_page(
        &self,
        offset: u64,
        maximum: usize,
        cancellation: &CancellationToken,
    ) -> Result<FilePage> {
        Ok(FilePage {
            offset,
            total: stamp(&self.version).len,
            bytes: self
                .read_bytes(offset, maximum, cancellation)?
                .into_boxed_slice(),
        })
    }
    fn read_bytes(
        &self,
        offset: u64,
        maximum: usize,
        cancellation: &CancellationToken,
    ) -> Result<Vec<u8>> {
        let Object::File(file) = &self.object else {
            return Err(FilesError::Invalid);
        };
        if offset > stamp(&self.version).len {
            return Err(FilesError::Invalid);
        }
        let count = usize::try_from((stamp(&self.version).len - offset).min(maximum as u64))
            .map_err(|_| FilesError::Invalid)?;
        let mut bytes = vec![0_u8; count];
        let mut done = 0;
        while done < count {
            check(cancellation)?;
            #[cfg(unix)]
            let read = file.read_at(&mut bytes[done..], offset + done as u64);
            #[cfg(windows)]
            let read = file.seek_read(&mut bytes[done..], offset + done as u64);
            match read {
                Ok(0) => return Err(FilesError::Changed),
                Ok(read) => done += read,
                Err(error) if error.kind() == std::io::ErrorKind::Interrupted => {}
                Err(error) => return Err(io(error)),
            }
        }
        self.verify(cancellation)?;
        Ok(bytes)
    }
    pub(super) fn list(
        &self,
        offset: usize,
        maximum: usize,
        cancellation: &CancellationToken,
    ) -> Result<DirectoryPage> {
        let Object::Directory(_, entries) = &self.object else {
            return Err(FilesError::Invalid);
        };
        if offset > entries.len() {
            return Err(FilesError::Invalid);
        }
        let mut page = Vec::new();
        let mut bytes = DirectoryPage::JSON_ENVELOPE_BYTES;
        for entry in entries.iter().skip(offset).take(maximum) {
            check(cancellation)?;
            let path = self.path.join_path(&entry.name)?;
            let name = String::from_utf8_lossy(entry.name.as_bytes());
            let cost = DirectoryEntry::maximum_json_bytes(&path, &name);
            if bytes + cost > MAXIMUM_DIRECTORY_PAGE_BYTES {
                if page.is_empty() {
                    return Err(FilesError::Capacity);
                }
                break;
            }
            bytes += cost;
            page.push(DirectoryEntry {
                path,
                name: name.into_owned(),
                kind: entry.kind,
            });
        }
        self.verify(cancellation)?;
        Ok(DirectoryPage {
            offset,
            total: entries.len(),
            entries: page,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_nested_directory_page_rejects_a_replaced_path() {
        let base = tempfile::tempdir().unwrap();
        let root = rsi_workspace_path::canonical_native_path(base.path().canonicalize().unwrap());
        let binding = FilesBinding::new(
            rsi_files_protocol::FilesCaller::default(),
            "session",
            "header",
            root.clone(),
        )
        .unwrap();
        let stop = CancellationToken::new();
        std::fs::create_dir_all(root.join("parent/child")).unwrap();
        let directory = open(
            &binding,
            RelativePath::new(b"parent/child").unwrap(),
            FileKind::Directory,
            &stop,
        )
        .unwrap();
        assert_eq!(directory.list(0, 10, &stop).unwrap().total, 0);
        // Windows can move the shared directory itself but pins ancestors with open descendants.
        let moved = if cfg!(windows) {
            "parent/child"
        } else {
            "parent"
        };
        std::fs::rename(root.join(moved), root.join("old")).unwrap();
        std::fs::create_dir_all(root.join("parent/child")).unwrap();
        assert_eq!(directory.list(0, 10, &stop), Err(FilesError::Changed));
    }
}
