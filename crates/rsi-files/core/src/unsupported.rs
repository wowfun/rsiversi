use rsi_files_protocol::{
    DirectoryPage, FileKind, FilePage, FilesBinding, FilesError, RelativePath, Result,
};
use rsi_files_protocol::{FileToken, OpenedFile};
use tokio_util::sync::CancellationToken;
#[derive(Debug)]
pub(super) enum Resource {}
pub(super) fn read_workspace_file(
    _: &FilesBinding,
    _: rsi_files_protocol::RelativePath,
    _: usize,
    _: &CancellationToken,
) -> Result<rsi_files_protocol::WorkspaceFile> {
    Err(FilesError::Unsupported)
}
pub(super) fn read_host_file(
    _: &FilesBinding,
    _: &rsi_files_protocol::ReadPath,
    _: usize,
    _: &CancellationToken,
) -> Result<Vec<u8>> {
    Err(FilesError::Unsupported)
}
pub(super) fn read_path(
    _: &rsi_files_protocol::PathRead,
    _: &CancellationToken,
) -> Result<rsi_files_protocol::PathPage> {
    Err(FilesError::Unsupported)
}
pub(super) fn open(
    _: &FilesBinding,
    _: RelativePath,
    _: FileKind,
    _: &CancellationToken,
) -> Result<Resource> {
    Err(FilesError::Unsupported)
}
impl Resource {
    pub(super) fn describe(&self, _: FileToken) -> OpenedFile {
        match *self {}
    }
    pub(super) fn read(&self, _: u64, _: usize, _: &CancellationToken) -> Result<FilePage> {
        match *self {}
    }
    pub(super) fn list(&self, _: usize, _: usize, _: &CancellationToken) -> Result<DirectoryPage> {
        match *self {}
    }
}
