use crate::{
    DirectoryPage, FileKind, FilePage, FilesError, MAXIMUM_DIRECTORY_ENTRIES,
    MAXIMUM_DIRECTORY_PAGE_ENTRIES, MAXIMUM_FILE_PAGE_BYTES, MAXIMUM_FILE_PATH_BYTES, Result,
};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

/// Bounded native filename bytes, interpreted only by the execution backend.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ReadPath(Box<[u8]>);
impl ReadPath {
    /// Accept a nonempty path without NUL; Unix bytes or Windows UTF-8.
    pub fn new(bytes: &[u8]) -> Result<Self> {
        Self::validate(bytes)?;
        Ok(Self(bytes.into()))
    }
    fn validate(bytes: &[u8]) -> Result<()> {
        if bytes.is_empty() || bytes.len() > MAXIMUM_FILE_PATH_BYTES || bytes.contains(&0) {
            return Err(FilesError::Invalid);
        }
        Ok(())
    }
    /// Exact native path bytes.
    pub fn as_bytes(&self) -> &[u8] {
        &self.0
    }
}
impl Serialize for ReadPath {
    fn serialize<S: serde::Serializer>(
        &self,
        serializer: S,
    ) -> std::result::Result<S::Ok, S::Error> {
        serializer.serialize_str(&hex::encode(&self.0))
    }
}
impl<'de> Deserialize<'de> for ReadPath {
    fn deserialize<D: serde::Deserializer<'de>>(
        deserializer: D,
    ) -> std::result::Result<Self, D::Error> {
        crate::decode_path(deserializer, Self::validate).map(Self)
    }
}

/// One validated finite read; possession does not grant host access.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(try_from = "RawPathRead")]
pub struct PathRead {
    cwd: PathBuf,
    path: ReadPath,
    kind: FileKind,
    offset: u64,
    maximum: usize,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawPathRead {
    cwd: PathBuf,
    path: ReadPath,
    kind: FileKind,
    offset: u64,
    maximum: usize,
}
impl TryFrom<RawPathRead> for PathRead {
    type Error = FilesError;
    fn try_from(raw: RawPathRead) -> Result<Self> {
        Self::new(raw.cwd, raw.path, raw.kind, raw.offset, raw.maximum)
    }
}
impl PathRead {
    /// Validate coordinates and page bounds without resolving the target path.
    pub fn new(
        cwd: PathBuf,
        path: ReadPath,
        kind: FileKind,
        offset: u64,
        maximum: usize,
    ) -> Result<Self> {
        let limit = match kind {
            FileKind::File => MAXIMUM_FILE_PAGE_BYTES,
            FileKind::Directory => MAXIMUM_DIRECTORY_PAGE_ENTRIES,
        };
        if !rsi_workspace_path::is_normalized_absolute_path(&cwd)
            || maximum == 0
            || maximum > limit
            || (kind == FileKind::Directory && offset > MAXIMUM_DIRECTORY_ENTRIES as u64)
        {
            return Err(FilesError::Invalid);
        }
        Ok(Self {
            cwd,
            path,
            kind,
            offset,
            maximum,
        })
    }
    /// Base on the selected execution host.
    pub fn cwd(&self) -> &Path {
        &self.cwd
    }
    /// Requested spelling, including any native parent or symlink components.
    pub const fn path(&self) -> &ReadPath {
        &self.path
    }
    /// Required object kind.
    pub const fn kind(&self) -> FileKind {
        self.kind
    }
    /// Byte or entry offset.
    pub const fn offset(&self) -> u64 {
        self.offset
    }
    /// Maximum bytes or entries.
    pub const fn maximum(&self) -> usize {
        self.maximum
    }
}

/// One finite read result, without a retained continuation token.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PathPage {
    /// Canonical absolute path bytes on the execution host.
    pub path: ReadPath,
    /// Captured page of the requested object.
    pub page: ReadPage,
}
/// Native page payload.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    content = "page",
    rename_all = "snake_case",
    deny_unknown_fields
)]
pub enum ReadPage {
    /// Regular-file bytes.
    File(FilePage),
    /// Immediate relative child names of the returned directory.
    Directory(DirectoryPage),
}
impl PathPage {
    /// Check an external reply before publishing it to trusted in-process callers.
    pub fn validate_for(&self, kind: FileKind, offset: u64, maximum: usize) -> Result<()> {
        let path = self.path.as_bytes();
        let absolute = if path.starts_with(b"/") {
            path.len() == 1
                || path[1..]
                    .split(|b| *b == b'/')
                    .all(|p| !p.is_empty() && p != b"." && p != b"..")
        } else {
            std::str::from_utf8(path).is_ok_and(rsi_workspace_path::is_normalized_absolute)
        };
        if !absolute {
            return Err(FilesError::Invalid);
        }
        match (&self.page, kind) {
            (ReadPage::File(page), FileKind::File) => page.validate_range(offset, maximum),
            (ReadPage::Directory(page), FileKind::Directory) => page.validate_range(
                &crate::RelativePath::default(),
                usize::try_from(offset).map_err(|_| FilesError::Invalid)?,
                maximum,
            ),
            _ => Err(FilesError::Invalid),
        }
    }
}

/// Bytes and permissions from one confined regular-file version.
#[derive(Debug)]
pub struct WorkspaceFile {
    /// Opened version on native watch providers. Remote pages have no local stamp.
    #[cfg(not(target_arch = "wasm32"))]
    pub stamp: Option<rsi_files_native_fs::FileStamp>,
    /// Complete contents within the caller's byte ceiling.
    pub bytes: Vec<u8>,
    /// Executable flag captured when the file was opened.
    pub executable: bool,
}

pub(super) async fn read_host_file<F: crate::Files + ?Sized>(
    files: &F,
    binding: crate::FilesBinding,
    path: ReadPath,
    maximum: usize,
    cancellation: tokio_util::sync::CancellationToken,
) -> Result<Vec<u8>> {
    if !(1..=crate::MAXIMUM_FILE_BODY_BYTES).contains(&maximum) {
        return Err(FilesError::Invalid);
    }
    let first = files
        .read_path(
            PathRead::new(
                binding.workspace().into(),
                path,
                FileKind::File,
                0,
                maximum.min(MAXIMUM_FILE_PAGE_BYTES),
            )?,
            cancellation.clone(),
        )
        .await?;
    let ReadPage::File(page) = first.page else {
        return Err(FilesError::Invalid);
    };
    if page.total > maximum as u64 {
        return Err(FilesError::Capacity);
    }
    if page.total <= MAXIMUM_FILE_PAGE_BYTES as u64 {
        return Ok(page.bytes.into_vec());
    }
    let resolved = first.path.as_bytes();
    let split = resolved
        .iter()
        .rposition(|byte| *byte == b'/' || (!resolved.starts_with(b"/") && *byte == b'\\'))
        .ok_or(FilesError::Invalid)?;
    let parent = if split == 0 || (split == 2 && resolved[1] == b':') {
        &resolved[..=split]
    } else {
        &resolved[..split]
    };
    #[cfg(unix)]
    let workspace =
        PathBuf::from(<std::ffi::OsStr as std::os::unix::ffi::OsStrExt>::from_bytes(parent));
    #[cfg(not(unix))]
    let workspace = PathBuf::from(std::str::from_utf8(parent).map_err(|_| FilesError::Invalid)?);
    let binding = binding.with_workspace(workspace);
    let relative = crate::RelativePath::new(&resolved[split + 1..])?;
    Ok(files
        .read_workspace_file(binding, relative, maximum, cancellation)
        .await?
        .bytes)
}

pub(super) async fn read_workspace_file<F: crate::Files + ?Sized>(
    files: &F,
    binding: crate::FilesBinding,
    relative: crate::RelativePath,
    maximum: usize,
    cancellation: tokio_util::sync::CancellationToken,
) -> Result<WorkspaceFile> {
    struct Hold<'a, F: crate::Files + ?Sized>(&'a F, crate::FilesBinding, crate::FileToken);
    impl<F: crate::Files + ?Sized> Drop for Hold<'_, F> {
        fn drop(&mut self) {
            let _ = self.0.release(&self.1, &self.2);
        }
    }
    if maximum > crate::MAXIMUM_FILE_BODY_BYTES {
        return Err(FilesError::Invalid);
    }
    let opened = files
        .open(
            binding.clone(),
            relative,
            FileKind::File,
            cancellation.clone(),
        )
        .await?;
    let hold = Hold(files, binding, opened.token);
    if opened.length > maximum as u64 {
        return Err(FilesError::Capacity);
    }
    let length = usize::try_from(opened.length).map_err(|_| FilesError::Capacity)?;
    let mut bytes = Vec::new();
    for offset in (0..length).step_by(MAXIMUM_FILE_PAGE_BYTES) {
        let page = files
            .read(
                hold.1.clone(),
                hold.2,
                offset as u64,
                MAXIMUM_FILE_PAGE_BYTES,
                cancellation.clone(),
            )
            .await?;
        if offset == 0 {
            bytes = page.bytes.into_vec();
            bytes.reserve_exact(length - bytes.len());
        } else {
            bytes.extend_from_slice(&page.bytes);
        }
    }
    Ok(WorkspaceFile {
        #[cfg(not(target_arch = "wasm32"))]
        stamp: None,
        bytes,
        executable: opened.executable,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn file_pages_decode_bounded_lowercase_hex_once_at_the_wire() {
        for length in [0, 1, 7, 9, 256, 65535, 65536] {
            let bytes = (0_u8..=255).cycle().take(length).collect();
            let page = FilePage {
                offset: 0,
                total: length as u64,
                bytes,
            };
            let wire = serde_json::to_value(&page).unwrap();
            assert_eq!(wire["bytes_hex"], hex::encode(&page.bytes));
            let restored: FilePage =
                serde_json::from_slice(&serde_json::to_vec(&wire).unwrap()).unwrap();
            assert_eq!(restored, page);
            assert_eq!(restored.bytes.into_vec().capacity(), length);
            assert_eq!(serde_json::from_value::<FilePage>(wire).unwrap(), page);
        }
        for invalid in [
            "f",
            "0F",
            "zz",
            "00 1",
            &"00".repeat(MAXIMUM_FILE_PAGE_BYTES + 1),
        ] {
            assert!(
                serde_json::from_value::<FilePage>(serde_json::json!({
                    "offset": 0, "total": 1, "bytes_hex": invalid
                }))
                .is_err()
            );
        }
    }

    #[test]
    fn finite_read_boundary_rejects_invalid_requests_and_mismatched_replies() {
        let request = PathRead::new(
            "/cwd".into(),
            ReadPath::new(b"../file").unwrap(),
            FileKind::File,
            1,
            2,
        )
        .unwrap();
        let mut wire = serde_json::to_value(&request).unwrap();
        wire["maximum"] = 65537.into();
        assert!(serde_json::from_value::<PathRead>(wire).is_err());
        for path in [b"".as_slice(), b"a\0b"] {
            assert!(ReadPath::new(path).is_err());
        }
        let valid = PathPage {
            path: ReadPath::new(b"/resolved/file").unwrap(),
            page: ReadPage::File(FilePage {
                offset: 1,
                total: 4,
                bytes: b"ab".as_slice().into(),
            }),
        };
        valid
            .validate_for(request.kind(), request.offset(), request.maximum())
            .unwrap();
        for path in [b"relative".as_slice(), b"/a/../b", b"/a//b"] {
            let mut page = valid.clone();
            page.path = ReadPath::new(path).unwrap();
            assert!(
                page.validate_for(request.kind(), request.offset(), request.maximum())
                    .is_err()
            );
        }
        for file in [
            FilePage {
                offset: 0,
                total: 4,
                bytes: b"ab".as_slice().into(),
            },
            FilePage {
                offset: 1,
                total: 4,
                bytes: b"a".as_slice().into(),
            },
        ] {
            let mut page = valid.clone();
            page.page = ReadPage::File(file);
            assert!(
                page.validate_for(request.kind(), request.offset(), request.maximum())
                    .is_err()
            );
        }
    }
}
