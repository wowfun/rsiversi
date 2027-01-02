//! Bounded read-only filesystem contracts. Authority belongs to the caller.
#![forbid(unsafe_code)]
#![warn(missing_docs)]
#![allow(clippy::missing_errors_doc)]

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use std::{fmt, path::PathBuf, sync::Arc, time::Duration};
use tokio_util::sync::CancellationToken;
mod path_read;
mod validation;
pub use path_read::{PathPage, PathRead, ReadPage, ReadPath, WorkspaceFile};

#[cfg(not(target_arch = "wasm32"))]
pub use rsi_files_native_fs::FileStamp;

/// Preferred exact file page size.
pub const PREFERRED_FILE_PAGE_BYTES: usize = 16 * 1024;
/// Hard exact file page size.
pub const MAXIMUM_FILE_PAGE_BYTES: usize = 64 * 1024;
/// Largest finite whole-file read; separate from model-facing page limits.
pub const MAXIMUM_FILE_BODY_BYTES: usize = 50 * 1024 * 1024;
/// Preferred directory page length.
pub const PREFERRED_DIRECTORY_PAGE_ENTRIES: usize = 128;
/// Hard directory page length.
pub const MAXIMUM_DIRECTORY_PAGE_ENTRIES: usize = 256;
/// Conservative encoded JSON byte budget for one directory page.
pub const MAXIMUM_DIRECTORY_PAGE_BYTES: usize = 64 * 1024;
/// Maximum entries retained in one directory snapshot.
pub const MAXIMUM_DIRECTORY_ENTRIES: usize = 4096;
/// Maximum aggregate exact name bytes in a directory snapshot.
pub const MAXIMUM_DIRECTORY_NAME_BYTES: usize = 1024 * 1024;
/// Maximum live token resources across provider generations in one process.
pub const MAXIMUM_FILE_TOKENS: usize = 64;
/// Maximum actual blocking jobs across provider generations in one process.
pub const MAXIMUM_FILE_JOBS: usize = 4;
/// Maximum relative path bytes.
pub const MAXIMUM_FILE_PATH_BYTES: usize = 16 * 1024;
/// Fixed token lifetime; reads do not extend it.
pub const FILE_TOKEN_LIFETIME: Duration = Duration::from_mins(5);

/// Read failure without exposing native absolute paths or credentials.
#[derive(Clone, Debug, Eq, PartialEq, thiserror::Error, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FilesError {
    /// Malformed request.
    #[error("invalid Files request")]
    Invalid,
    /// Binding does not match the token's admitted caller.
    #[error("Files binding changed")]
    Binding,
    /// The relative name is absent below a successfully opened root.
    #[error("Files path does not exist")]
    Missing,
    /// Unavailable provider/root, expired or released token/object.
    #[error("Files object unavailable")]
    Unavailable,
    /// Object changed since the captured version.
    #[error("Files object changed; refresh required")]
    Changed,
    /// Provider resource budget exhausted.
    #[error("Files capacity exhausted")]
    Capacity,
    /// Caller cancellation or retired provider.
    #[error("Files read cancelled")]
    Cancelled,
    /// Platform cannot supply the promised filesystem confinement.
    #[error("Files unsupported on this platform")]
    Unsupported,
    /// An admitted operation has no verifiable acknowledgement.
    #[error("Files outcome is unknown")]
    OutcomeUnknown,
    /// Native filesystem rejected this operation.
    #[error("Files I/O failed")]
    Io,
}
/// Files operation result.
pub type Result<T> = std::result::Result<T, FilesError>;

/// Opaque identity issued by a trusted caller for its service generation.
#[derive(Clone, Default)]
pub struct FilesCaller(Arc<()>);
impl fmt::Debug for FilesCaller {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("FilesCaller").finish_non_exhaustive()
    }
}
impl PartialEq for FilesCaller {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}
impl Eq for FilesCaller {}

/// Non-wire binding supplied only after the caller's own authority checks.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FilesBinding {
    caller: FilesCaller,
    scope: Arc<BindingScope>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct BindingScope {
    subject: Box<str>,
    revision: Box<str>,
    workspace: PathBuf,
}
impl FilesBinding {
    /// Bind an authorized subject to its native root. An empty revision selects an unversioned subject.
    pub fn new(
        caller: FilesCaller,
        subject: &str,
        revision: &str,
        workspace: PathBuf,
    ) -> Result<Self> {
        if subject.is_empty()
            || [subject, revision]
                .iter()
                .any(|value| value.len() > 256 || value.chars().any(char::is_control))
            || !rsi_workspace_path::is_normalized_absolute_path(&workspace)
        {
            return Err(FilesError::Invalid);
        }
        Ok(Self {
            caller,
            scope: Arc::new(BindingScope {
                subject: subject.into(),
                revision: revision.into(),
                workspace,
            }),
        })
    }
    /// Owning caller generation for lifecycle cleanup.
    pub fn caller(&self) -> &FilesCaller {
        &self.caller
    }
    /// Scopes a trusted in-process binding without changing its subject or paths.
    #[must_use]
    pub fn with_caller(mut self, caller: FilesCaller) -> Self {
        self.caller = caller;
        self
    }

    fn with_workspace(mut self, workspace: PathBuf) -> Self {
        Arc::make_mut(&mut self.scope).workspace = workspace;
        self
    }

    /// Exact native root selected by the trusted caller.
    pub fn workspace(&self) -> &std::path::Path {
        &self.scope.workspace
    }
}

/// Validated relative filename bytes; serialized as lowercase hex.
#[derive(Clone, Debug, Default, Eq, PartialEq, Ord, PartialOrd)]
pub struct RelativePath(Box<[u8]>);

fn valid_component(bytes: &[u8]) -> bool {
    !matches!(bytes, b"" | b"." | b"..") && !bytes.contains(&0)
}

impl RelativePath {
    /// Validate exact path bytes. Empty selects the root directory.
    pub fn new(bytes: &[u8]) -> Result<Self> {
        Self::validate(bytes)?;
        Ok(Self(bytes.into()))
    }
    fn validate(bytes: &[u8]) -> Result<()> {
        if bytes.len() > MAXIMUM_FILE_PATH_BYTES
            || (!bytes.is_empty()
                && bytes
                    .split(|b| *b == b'/')
                    .any(|part| !valid_component(part)))
        {
            return Err(FilesError::Invalid);
        }
        Ok(())
    }
    /// Exact relative bytes, without lossy filename decoding.
    pub fn as_bytes(&self) -> &[u8] {
        &self.0
    }
    /// Retain a single child name that can be joined to this directory.
    /// The returned path is relative to this directory and omits the prefix.
    pub fn entry_name(&self, name: Vec<u8>) -> Result<Self> {
        self.entry_length(&name)?;
        Ok(Self(name.into_boxed_slice()))
    }
    /// Append one native filename, validating the resulting relative path.
    pub fn join(&self, name: &[u8]) -> Result<Self> {
        Ok(self.append(name, self.entry_length(name)?))
    }
    /// Join a validated cwd-relative path to this prefix.
    pub fn join_path(&self, suffix: &Self) -> Result<Self> {
        if suffix.0.is_empty() {
            return Ok(self.clone());
        }
        Ok(self.append(&suffix.0, self.joined_length(suffix.0.len())?))
    }
    fn entry_length(&self, name: &[u8]) -> Result<usize> {
        let length = self.joined_length(name.len())?;
        if !valid_component(name) || name.contains(&b'/') {
            return Err(FilesError::Invalid);
        }
        Ok(length)
    }
    fn joined_length(&self, suffix: usize) -> Result<usize> {
        let length = self.0.len() + usize::from(!self.0.is_empty()) + suffix;
        if length > MAXIMUM_FILE_PATH_BYTES {
            return Err(FilesError::Invalid);
        }
        Ok(length)
    }
    fn append(&self, suffix: &[u8], length: usize) -> Self {
        let mut bytes = Vec::with_capacity(length);
        bytes.extend_from_slice(&self.0);
        if !bytes.is_empty() {
            bytes.push(b'/');
        }
        bytes.extend_from_slice(suffix);
        Self(bytes.into_boxed_slice())
    }
}
impl Serialize for RelativePath {
    fn serialize<S: serde::Serializer>(
        &self,
        serializer: S,
    ) -> std::result::Result<S::Ok, S::Error> {
        serializer.serialize_str(&hex::encode(&self.0))
    }
}
impl<'de> Deserialize<'de> for RelativePath {
    fn deserialize<D: serde::Deserializer<'de>>(
        deserializer: D,
    ) -> std::result::Result<Self, D::Error> {
        decode_path(deserializer, Self::validate).map(Self)
    }
}

#[derive(Deserialize)]
#[serde(transparent)]
struct WireHex<'a>(#[serde(borrow)] std::borrow::Cow<'a, str>);

fn decode_path<'de, D: serde::Deserializer<'de>>(
    input: D,
    validate: impl FnOnce(&[u8]) -> Result<()>,
) -> std::result::Result<Box<[u8]>, D::Error> {
    use serde::de::Error as _;
    let WireHex(text) = WireHex::deserialize(input)?;
    if text.len() > 2 * MAXIMUM_FILE_PATH_BYTES || !text.len().is_multiple_of(2) {
        return Err(D::Error::custom(FilesError::Invalid));
    }
    let mut bytes = vec![0; text.len() / 2].into_boxed_slice();
    hex::decode_to_slice(text.as_bytes(), &mut bytes).map_err(D::Error::custom)?;
    validate(&bytes).map_err(D::Error::custom)?;
    Ok(bytes)
}

/// Bounded correlation handle, not an authorization credential.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub struct FileToken(u128);

impl From<u128> for FileToken {
    fn from(value: u128) -> Self {
        Self(value)
    }
}

impl Serialize for FileToken {
    fn serialize<S: serde::Serializer>(
        &self,
        serializer: S,
    ) -> std::result::Result<S::Ok, S::Error> {
        serializer.collect_str(&format_args!("{:032x}", self.0))
    }
}

impl<'de> Deserialize<'de> for FileToken {
    fn deserialize<D: serde::Deserializer<'de>>(input: D) -> std::result::Result<Self, D::Error> {
        use serde::de::Error as _;
        let WireHex(text) = WireHex::deserialize(input)?;
        if text.len() != 32 {
            return Err(D::Error::custom(FilesError::Invalid));
        }
        let mut value = 0_u128;
        for byte in text.bytes() {
            let digit = match byte {
                b'0'..=b'9' => byte - b'0',
                b'a'..=b'f' => byte - b'a' + 10,
                _ => return Err(D::Error::custom(FilesError::Invalid)),
            };
            value = (value << 4) | u128::from(digit);
        }
        Ok(Self(value))
    }
}

/// Object type admitted by a read operation.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FileKind {
    /// Regular file.
    File,
    /// Directory with a bounded captured enumeration.
    Directory,
}
/// Opened read resource and its captured length.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OpenedFile {
    /// Exact path opened from the retained root.
    pub path: RelativePath,
    /// Correlation handle required on continuation.
    pub token: FileToken,
    /// Regular file or directory.
    pub kind: FileKind,
    /// Whether the captured regular file has any executable permission bit.
    /// Directories report false; changes belong to the same version as its bytes.
    pub executable: bool,
    /// Opaque native stamp for a regular file. Directories have no byte version.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    /// File bytes or directory entries at capture.
    pub length: u64,
}
/// Exact, bounded regular-file page.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FilePage {
    /// First byte offset.
    pub offset: u64,
    /// Captured total length.
    pub total: u64,
    /// Exact bytes, including invalid UTF-8 and terminal controls.
    #[serde(rename = "bytes_hex", with = "page_bytes")]
    pub bytes: Box<[u8]>,
}

mod page_bytes {
    use super::WireHex;
    use serde::{Deserialize, Deserializer, Serializer, de::Error as _};

    pub(super) fn serialize<S: Serializer>(bytes: &[u8], serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&hex::encode(bytes))
    }

    pub(super) fn deserialize<'de, D: Deserializer<'de>>(input: D) -> Result<Box<[u8]>, D::Error> {
        let WireHex(text) = WireHex::deserialize(input)?;
        if text.len() > 2 * super::MAXIMUM_FILE_PAGE_BYTES || !text.len().is_multiple_of(2) {
            return Err(D::Error::custom("invalid file page byte length"));
        }
        let digit = |value| match value {
            b'0'..=b'9' => Ok(value - b'0'),
            b'a'..=b'f' => Ok(value - b'a' + 10),
            _ => Err(D::Error::custom("invalid lowercase file page hex")),
        };
        let mut bytes = Vec::with_capacity(text.len() / 2);
        for pair in text.as_bytes().chunks_exact(2) {
            bytes.push(digit(pair[0])? << 4 | digit(pair[1])?);
        }
        Ok(bytes.into_boxed_slice())
    }
}
/// One untrusted directory entry; symlinks and special files are not selectable.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DirectoryEntry {
    /// Lossy UTF-8 label; render as untrusted text.
    pub name: String,
    /// Exact relative path for future open.
    pub path: RelativePath,
    /// None for symlinks, sockets, devices and other non-readable kinds.
    pub kind: Option<FileKind>,
}
impl DirectoryEntry {
    /// Upper bound for a JSON array member, including its separator, before copying its name.
    pub fn maximum_json_bytes(path: &RelativePath, name: &str) -> usize {
        // Hex paths use two bytes per input byte. JSON name escapes use at most six.
        name.len()
            .saturating_mul(6)
            .saturating_add(128 + path.as_bytes().len() * 2)
    }
}
/// One bounded page of an immutable directory enumeration.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DirectoryPage {
    /// First entry offset.
    pub offset: usize,
    /// Captured total entry count.
    pub total: usize,
    /// Entries ordered by exact native name bytes.
    pub entries: Vec<DirectoryEntry>,
}
impl DirectoryPage {
    /// Allowance for the page's numeric coordinates, field names and array delimiters.
    pub const JSON_ENVELOPE_BYTES: usize = 256;
}

/// A nonempty batch of non-root workspace names.
#[derive(Clone, Debug, Eq, PartialEq, Deserialize)]
#[serde(try_from = "Vec<RelativePath>")]
pub struct PresenceQuery(Arc<[RelativePath]>);

impl PresenceQuery {
    /// Exact input order for the result array.
    pub fn paths(&self) -> &[RelativePath] {
        &self.0
    }
}
impl TryFrom<Vec<RelativePath>> for PresenceQuery {
    type Error = FilesError;
    fn try_from(paths: Vec<RelativePath>) -> Result<Self> {
        if paths.is_empty() || paths.len() > MAXIMUM_DIRECTORY_PAGE_ENTRIES {
            return Err(FilesError::Invalid);
        }
        let mut bytes = 0;
        for path in &paths {
            bytes += path.as_bytes().len();
            if path.as_bytes().is_empty() || bytes > MAXIMUM_FILE_PATH_BYTES {
                return Err(FilesError::Invalid);
            }
        }
        Ok(Self(paths.into()))
    }
}
impl Serialize for PresenceQuery {
    fn serialize<S: serde::Serializer>(
        &self,
        serializer: S,
    ) -> std::result::Result<S::Ok, S::Error> {
        self.paths().serialize(serializer)
    }
}

/// A no-follow metadata observation. Opening an entry requires fresh authorization.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum PathPresence {
    /// Regular file.
    File,
    /// Directory.
    Directory,
    /// No such workspace name.
    Absent,
    /// Inaccessible, special or linked entry.
    Unavailable,
}

/// Shared reader. Entrypoints must establish current authority before every call.
#[async_trait]
pub trait Files: fmt::Debug + Send + Sync + 'static {
    /// Check names under this workspace without reading content or retaining tokens.
    async fn presence(
        &self,
        _binding: FilesBinding,
        _query: PresenceQuery,
        _cancellation: CancellationToken,
    ) -> Result<Vec<PathPresence>> {
        Err(FilesError::Unsupported)
    }
    /// Open a confined regular file for native change detection without reading its body.
    #[cfg(not(target_arch = "wasm32"))]
    async fn stat_workspace_file(
        &self,
        _binding: FilesBinding,
        _path: RelativePath,
        _cancellation: CancellationToken,
    ) -> Result<(FileStamp, bool)> {
        Err(FilesError::Unsupported)
    }
    /// Read one confined workspace version with its executable flag.
    async fn read_workspace_file(
        &self,
        binding: FilesBinding,
        path: RelativePath,
        maximum: usize,
        cancellation: CancellationToken,
    ) -> Result<WorkspaceFile> {
        path_read::read_workspace_file(self, binding, path, maximum, cancellation).await
    }
    /// Read one file on the execution host under caller-authorized host scope.
    async fn read_host_file(
        &self,
        binding: FilesBinding,
        path: ReadPath,
        maximum: usize,
        cancellation: CancellationToken,
    ) -> Result<Vec<u8>> {
        path_read::read_host_file(self, binding, path, maximum, cancellation).await
    }
    /// Resolve and read one page on this execution host; caller owns read authority.
    async fn read_path(
        &self,
        request: PathRead,
        cancellation: CancellationToken,
    ) -> Result<PathPage>;
    /// Release a caller generation after its owner has stopped and drained admission.
    fn release_caller(&self, caller: &FilesCaller);
    /// Inspect admitted metadata under a currently authorized binding.
    fn describe(&self, binding: &FilesBinding, token: &FileToken) -> Result<OpenedFile>;
    /// Acquire a new bounded token and capture its object version.
    async fn open(
        &self,
        binding: FilesBinding,
        path: RelativePath,
        kind: FileKind,
        cancellation: CancellationToken,
    ) -> Result<OpenedFile>;
    /// Read exact file bytes, rechecking both token binding and object version.
    async fn read(
        &self,
        binding: FilesBinding,
        token: FileToken,
        offset: u64,
        maximum: usize,
        cancellation: CancellationToken,
    ) -> Result<FilePage>;
    /// Read a directory page, rejecting a changed enumeration.
    async fn list(
        &self,
        binding: FilesBinding,
        token: FileToken,
        offset: usize,
        maximum: usize,
        cancellation: CancellationToken,
    ) -> Result<DirectoryPage>;
    /// Release a token early; absent tokens are already released.
    fn release(&self, binding: &FilesBinding, token: &FileToken) -> Result<()>;
}
/// Nominal Local capability for the reader provider.
#[derive(Debug)]
pub struct FilesContract;
impl rsi_meta_contract::LocalContract for FilesContract {
    const KEY: &'static str = "rsi.files";
    type Service = dyn Files;
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn presence_requires_a_bounded_batch_of_non_root_paths() {
        let path = RelativePath::new(b"a").unwrap();
        let exact = vec![path.clone(); MAXIMUM_DIRECTORY_PAGE_ENTRIES];
        let query = PresenceQuery::try_from(exact).unwrap();
        let encoded = serde_json::to_vec(&query).unwrap();
        assert_eq!(
            serde_json::from_slice::<PresenceQuery>(&encoded).unwrap(),
            query
        );
        for invalid in [r"[]", r#"[""]"#, r#"["2e2e2f78"]"#] {
            assert!(serde_json::from_str::<PresenceQuery>(invalid).is_err());
        }
        let max = RelativePath::new(&vec![b'a'; MAXIMUM_FILE_PATH_BYTES]).unwrap();
        assert!(PresenceQuery::try_from(vec![max, path.clone()]).is_err());
        assert!(PresenceQuery::try_from(vec![path; MAXIMUM_DIRECTORY_PAGE_ENTRIES + 1]).is_err());
    }
    #[test]
    fn exact_paths_round_trip_and_reject_escape_before_native_work() {
        for path in [b"a/\xff".as_slice(), b"\xe4\xb8\xad\xe6\x96\x87", b""] {
            let value = RelativePath::new(path).unwrap();
            assert_eq!(
                serde_json::from_str::<RelativePath>(&serde_json::to_string(&value).unwrap())
                    .unwrap(),
                value
            );
        }
        for path in ["/a", "../a", "a/../b", "a//b", "a/", "./a", "\0"] {
            assert_eq!(RelativePath::new(path.as_bytes()), Err(FilesError::Invalid));
        }
        assert!(RelativePath::new(&vec![b'a'; MAXIMUM_FILE_PATH_BYTES + 1]).is_err());
        assert!(serde_json::from_str::<RelativePath>("\"2e2e2f78\"").is_err());
        assert!(serde_json::from_str::<FileToken>("\"x\"").is_err());
    }
    #[test]
    fn path_wire_decoding_preserves_bytes_and_path_specific_rules() {
        for input in [r#""61Ff""#, r#""6\u0031Ff""#] {
            let path: RelativePath = serde_json::from_slice(input.as_bytes()).unwrap();
            let native: ReadPath = serde_json::from_reader(input.as_bytes()).unwrap();
            assert_eq!(path.as_bytes(), b"a\xff");
            assert_eq!(native.as_bytes(), path.as_bytes());
            assert_eq!(serde_json::to_string(&path).unwrap(), r#""61ff""#);
        }
        let maximum = format!(r#""{}""#, "61".repeat(MAXIMUM_FILE_PATH_BYTES));
        assert_eq!(
            serde_json::from_str::<ReadPath>(&maximum)
                .unwrap()
                .as_bytes()
                .len(),
            MAXIMUM_FILE_PATH_BYTES
        );
        let oversized = format!(r#""{}""#, "61".repeat(MAXIMUM_FILE_PATH_BYTES + 1));
        for invalid in [r#""6""#, r#""xz""#, r#""00""#, oversized.as_str()] {
            assert!(serde_json::from_str::<RelativePath>(invalid).is_err());
            assert!(serde_json::from_str::<ReadPath>(invalid).is_err());
        }
        for (input, relative, native) in [(r#""""#, true, false), (r#""2e2e""#, false, true)] {
            assert_eq!(
                serde_json::from_str::<RelativePath>(input).is_ok(),
                relative
            );
            assert_eq!(serde_json::from_str::<ReadPath>(input).is_ok(), native);
        }
    }

    #[test]
    fn tokens_are_fixed_width_lowercase_hex_and_keep_issuer_order() {
        let numbers = [
            0,
            1,
            15,
            16,
            1 << 64,
            0x0123_4567_89ab_cdef_0123_4567_89ab_cdef,
            u128::MAX,
        ];
        let tokens = numbers.map(FileToken::from);
        assert!(tokens.is_sorted());
        for value in numbers {
            let token = FileToken::from(value);
            let encoded = format!(r#""{value:032x}""#);
            assert_eq!(serde_json::to_string(&token).unwrap(), encoded);
            assert_eq!(serde_json::from_str::<FileToken>(&encoded).unwrap(), token);
        }
        for invalid in [
            "0".repeat(31),
            "f".repeat(33),
            "A".repeat(32),
            "g".repeat(32),
            format!("+{}", "0".repeat(31)),
        ] {
            assert!(serde_json::from_value::<FileToken>(invalid.into()).is_err());
        }
    }
    #[test]
    fn joined_path_validates_one_component_and_the_combined_length() {
        let root = RelativePath::default();
        let parent = root.join(b"docs").unwrap();
        for invalid in [b"".as_slice(), b".", b"..", b"x/y", b"x\0y"] {
            assert_eq!(parent.join(invalid), Err(FilesError::Invalid));
            assert_eq!(
                parent.entry_name(invalid.to_vec()),
                Err(FilesError::Invalid)
            );
        }
        assert_eq!(parent.join(b"\xff").unwrap().as_bytes(), b"docs/\xff");
        let name = vec![b'x'; MAXIMUM_FILE_PATH_BYTES - 5];
        let full = parent.join(&name).unwrap();
        let component = parent.entry_name(name.clone()).unwrap();
        assert_eq!(component.as_bytes(), name);
        assert_eq!(parent.join_path(&component).unwrap(), full);
        assert_eq!(full.entry_name(vec![b'x']), Err(FilesError::Invalid));
        assert_eq!(full.as_bytes().len(), MAXIMUM_FILE_PATH_BYTES);
        assert_eq!(full.join(b"x"), Err(FilesError::Invalid));
    }
    #[test]
    fn joining_validated_paths_preserves_native_bytes_and_the_combined_bound() {
        let root = RelativePath::new(b"").unwrap();
        let dir = RelativePath::new(b"dir").unwrap();
        let tail = RelativePath::new(b"nested/\xff").unwrap();
        assert_eq!(root.join_path(&tail).unwrap(), tail);
        assert_eq!(tail.join_path(&root).unwrap(), tail);
        assert_eq!(dir.join_path(&tail).unwrap().as_bytes(), b"dir/nested/\xff");
        let full = RelativePath::new(&vec![b'a'; MAXIMUM_FILE_PATH_BYTES]).unwrap();
        assert_eq!(dir.join_path(&full), Err(FilesError::Invalid));
    }

    #[test]
    fn rebinding_shares_the_scope_but_keeps_caller_identity_separate() {
        let caller = FilesCaller::default();
        let other = FilesCaller::default();
        let binding = FilesBinding::new(caller.clone(), "s", "r", "/work".into()).unwrap();
        let rebound = binding.clone().with_caller(other.clone());
        assert_ne!(binding, rebound);
        assert!(std::ptr::eq(binding.workspace(), rebound.workspace()));
        let host = binding.clone().with_workspace("/host".into());
        assert_eq!(binding.workspace(), std::path::Path::new("/work"));
        assert_eq!(
            host,
            FilesBinding::new(caller.clone(), "s", "r", "/host".into()).unwrap()
        );
        assert_eq!(
            rebound,
            FilesBinding::new(other, "s", "r", "/work".into()).unwrap()
        );
        assert_ne!(
            binding,
            FilesBinding::new(caller.clone(), "s", "r2", "/work".into()).unwrap()
        );
        assert_ne!(
            binding,
            FilesBinding::new(caller.clone(), "t", "r", "/work".into()).unwrap()
        );
        assert_ne!(
            binding,
            FilesBinding::new(caller, "s", "r", "/other".into()).unwrap()
        );
    }

    #[test]
    fn caller_identity_is_not_value_equality_and_binding_is_bounded() {
        for cwd in ["/target/work", "D:/target/work"] {
            assert!(FilesBinding::new(FilesCaller::default(), "s", "h", cwd.into()).is_ok());
        }
        let caller = FilesCaller::default();
        assert_eq!(caller, caller.clone());
        assert_ne!(caller, FilesCaller::default());
        let unversioned = FilesBinding::new(caller.clone(), "session", "", "/".into()).unwrap();
        let versioned = FilesBinding::new(caller.clone(), "session", "1", "/".into()).unwrap();
        assert_ne!(unversioned, versioned);
        assert!(FilesBinding::new(caller.clone(), "", "", "/".into()).is_err());
        assert!(FilesBinding::new(caller.clone(), "session", "header", "relative".into()).is_err());
        assert!(FilesBinding::new(caller, &"s".repeat(257), "header", "/".into()).is_err());
    }
}
