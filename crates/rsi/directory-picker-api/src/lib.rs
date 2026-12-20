//! Bounded standard-product directory selection over an authenticated API.
#![forbid(unsafe_code)]
#![warn(missing_docs)]
#![allow(clippy::missing_errors_doc)]
use async_trait::async_trait;
use rsi_api_protocol::{
    ApiClient, ApiClientContract, ApiError, OperationAccess, OperationClass, OperationEffect,
    OperationId, OperationSpec, RequestEncoding, call_json, measure_json,
};
pub use rsi_execution_protocol::ExecutionLocation;
use rsi_meta::{
    ActivationPlan, ConfigValue, LocalContract, MetaError, PluginFactory, PreparedActivation,
};
use serde::{Deserialize, Serialize};
use std::{fmt, sync::Arc};
/// Maximum encoded directory reply bytes.
pub const MAXIMUM_REPLY: usize = 2 * 1024 * 1024;
/// Maximum selectable entries in one sorted window.
pub const MAXIMUM_ENTRIES: usize = 1000;
/// Maximum UTF-8 path bytes.
pub const MAXIMUM_PATH: usize = 16 * 1024;
/// Component limit in Unix UTF-8 bytes or Windows UTF-16 code units.
pub const MAXIMUM_NAME: usize = 255;
/// A structurally valid window fits if the requested path plus all entry
/// names and paths use at most this many UTF-8 bytes. Compact JSON adds
/// at most 128 fixed bytes, 64 per entry (including commas) and 3 per
/// breadcrumb. Each byte of string data escapes to at most six bytes.
/// Reserve three full paths for the parent, home and breadcrumb text.
pub const GUARANTEED_LISTING_TEXT: usize =
    (MAXIMUM_REPLY - 128 - 64 * MAXIMUM_ENTRIES - 3 * MAXIMUM_PATH) / 6 - 3 * MAXIMUM_PATH;
/// Known domain failures, distinct from transport uncertainty.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Failure {
    /// The serving Host cannot reveal a directory on a desktop.
    DesktopUnavailable,
    /// No native implementation on this Host.
    Unsupported,
    /// Composition did not supply a default home.
    HomeUnavailable,
    /// Input failed the picker contract.
    Invalid,
    /// Filesystem access failed before a mutation succeeded.
    Io {
        /// Bounded human-readable I/O category.
        message: String,
    },
    /// The caller or plugin retired before further work.
    Cancelled,
    /// Read deadline elapsed while actual work may still drain.
    TimedOut,
    /// Creation may have succeeded; read back explicitly before another action.
    OutcomeUnknown,
    /// The desktop may already have received the directory.
    RevealUnknown,
}
impl fmt::Display for Failure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::DesktopUnavailable => f.write_str("The Host file manager is unavailable"),
            Self::Unsupported => {
                f.write_str("Directory browsing is unsupported on this Host; enter a path manually")
            }
            Self::HomeUnavailable => {
                f.write_str("Host home is unavailable; enter an absolute directory path")
            }
            Self::Invalid => f.write_str("Invalid directory path or folder name"),
            Self::Io { message } => write!(f, "Directory access failed: {message}"),
            Self::Cancelled => f.write_str("Directory request cancelled"),
            Self::TimedOut => f.write_str("Directory read timed out"),
            Self::OutcomeUnknown => f.write_str(
                "Folder creation outcome is unknown. Read the parent directory to check before creating again",
            ),
            Self::RevealUnknown => f.write_str("The file manager handoff outcome is unknown. Check the Host desktop before trying again"),
        }
    }
}
/// Domain result inside the authenticated transport result.
pub type Result<T> = std::result::Result<T, Failure>;
/// Broad launcher category for local desktop application handoff.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LocalAppCategory {
    /// Operating system default handler for a file type.
    SystemDefault,
    /// Platform file manager.
    FileManager,
    /// Code editor or IDE.
    Editor,
    /// Standalone terminal emulator.
    Terminal,
}
/// Bounded launcher icon bytes encoded for authenticated browser/desktop display.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AppIcon {
    /// Verified image media type (`image/png` or `image/svg+xml`).
    pub content_type: String,
    /// Standard base64-encoded icon bytes (max 128 KiB raw).
    pub data_base64: String,
}
impl AppIcon {
    /// Maximum encoded base64 length for a 128 KiB icon payload.
    pub const MAXIMUM_BASE64_BYTES: usize = 180 * 1024;
    /// Validates icon media type and bounded base64 payload before client exposure.
    pub fn validate(&self) -> Result<()> {
        if !matches!(self.content_type.as_str(), "image/png" | "image/svg+xml")
            || self.data_base64.is_empty()
            || self.data_base64.len() > Self::MAXIMUM_BASE64_BYTES
            || !self
                .data_base64
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'/' | b'='))
        {
            Err(Failure::Invalid)
        } else {
            Ok(())
        }
    }
}
/// One verified local desktop application available on the serving Host.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LocalApp {
    /// Stable lowercase launcher identifier.
    pub id: String,
    /// Human-readable application name.
    pub label: String,
    /// Launcher category.
    pub category: LocalAppCategory,
    /// Whether the serving Host can serve a cached icon via `app-icon/1/read`.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub has_icon: bool,
}
/// Explicit request to open an existing local path in a verified local application.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OpenAppRequest {
    /// Exact launcher ID returned by `apps`.
    pub app_id: String,
    /// Existing absolute local directory or file path.
    pub path: String,
}
/// Validates a launcher identifier before dispatch.
pub fn validate_app_id(id: &str) -> Result<()> {
    if id.is_empty()
        || id.len() > 64
        || !id
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-')
    {
        Err(Failure::Invalid)
    } else {
        Ok(())
    }
}
/// Explicit location selection; the contained data does not confer authority.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AtLocation<T> {
    /// The machine whose directory namespace is selected.
    pub location: ExecutionLocation,
    /// Closed operation-specific input.
    pub request: T,
}
/// Platform and current grant availability; contains no paths.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Status {
    /// Platform implementation exists.
    pub supported: bool,
    /// The authenticated origin currently has a configuration grant.
    pub allowed: bool,
    /// The Host desktop can open an OS native folder picker for this local credential.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub native_pick: bool,
}
/// One explicit list request; no cursor is accepted.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ListRequest {
    /// None selects composition's captured home.
    pub path: Option<String>,
}
/// One directory name and its physical target.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Entry {
    /// Exact UTF-8 name in the requested parent.
    pub name: String,
    /// Resolved physical directory.
    pub path: String,
    /// Name starts with a dot.
    pub hidden: bool,
    /// The selected entry is a symbolic link.
    pub symlink: bool,
}
/// Bounded physical directory window with explicit omissions.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Listing {
    /// Echo of the original path selection.
    pub requested: Option<String>,
    /// Physical opened parent.
    pub path: String,
    /// Captured home, resolved to its physical directory if available.
    pub home: Option<String>,
    /// Path components after the filesystem root.
    pub breadcrumbs: Vec<String>,
    /// Sorted selectable directories.
    pub entries: Vec<Entry>,
    /// Entry or encoded-byte bound omitted further entries.
    pub truncated: bool,
    /// The directory contained names or targets outside the response format.
    pub unrepresentable: bool,
}
/// Explicit single-level creation request.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreateRequest {
    /// Absolute parent, resolved before acquiring its handle.
    pub parent: String,
    /// One valid name fragment.
    pub name: String,
}
/// Confirmed created path bound to the original request.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Created {
    /// Original parent selection.
    pub requested_parent: String,
    /// Physical parent used by the operation.
    pub parent: String,
    /// Original name.
    pub name: String,
    /// Physical result.
    pub path: String,
}
/// Validates absolute Unix or local-drive UTF-8 paths without filesystem I/O.
pub fn validate_path(path: &str) -> Result<()> {
    let drive = path.as_bytes();
    let windows = drive.len() >= 3
        && drive[0].is_ascii_alphabetic()
        && drive[1] == b':'
        && matches!(drive[2], b'/' | b'\\');
    if (!path.starts_with('/') && !windows)
        || path.starts_with("//")
        || path.len() > MAXIMUM_PATH
        || path.contains('\0')
    {
        Err(Failure::Invalid)
    } else {
        Ok(())
    }
}
impl ListRequest {
    /// Checks the optional path before accessing the selected location.
    pub fn validate(&self) -> Result<()> {
        self.path.as_deref().map_or(Ok(()), validate_path)
    }
}

// UTF-8 is at least as long as UTF-16 in code units. Only longer drive names
// need the second count, and it can stop at the first excess unit.
fn name_fits(parent: &str, name: &str) -> bool {
    name.len() <= MAXIMUM_NAME
        || (!parent.starts_with('/') && name.encode_utf16().nth(MAXIMUM_NAME).is_none())
}

impl CreateRequest {
    /// Validates one parent and exactly one creation name before mutation.
    pub fn validate(&self) -> Result<()> {
        validate_path(&self.parent)?;
        if self.name.is_empty()
            || !name_fits(&self.parent, &self.name)
            || matches!(self.name.as_str(), "." | "..")
            || self.name.contains(['/', '\\', '\0'])
        {
            Err(Failure::Invalid)
        } else {
            Ok(())
        }
    }
}
/// Canonical reply components, excluding the Unix or Windows drive root.
/// Callers must validate the absolute path before extracting components.
pub fn path_components(path: &str) -> Vec<String> {
    components(path).map(str::to_owned).collect()
}
fn components(path: &str) -> impl Iterator<Item = &str> {
    path.get(if path.starts_with('/') { 1 } else { 3 }..)
        .unwrap_or("")
        .split('/')
        .filter(|part| !part.is_empty())
}
fn is_child_path(path: &str, parent: &str, name: &str) -> bool {
    path.rsplit_once('/') == Some((parent.trim_end_matches('/'), name))
}
fn validate_physical(path: &str) -> Result<()> {
    validate_path(path)?;
    let windows = !path.starts_with('/');
    if windows
        && (!path.as_bytes()[0].is_ascii_uppercase()
            || path.as_bytes()[2] != b'/'
            || path.contains('\\'))
    {
        return Err(Failure::Invalid);
    }
    let tail = &path[if windows { 3 } else { 1 }..];
    if !tail.is_empty() && tail.split('/').any(|part| matches!(part, "" | "." | "..")) {
        return Err(Failure::Invalid);
    }
    Ok(())
}
impl Listing {
    /// Validates a remote window before it reaches presentation code.
    pub fn validate(&self, request: &ListRequest) -> Result<()> {
        validate_physical(&self.path)?;
        if let Some(home) = &self.home {
            validate_physical(home)?;
        }
        if self.requested != request.path
            || self.entries.len() > MAXIMUM_ENTRIES
            || components(&self.path).ne(self.breadcrumbs.iter().map(String::as_str))
        {
            return Err(Failure::Invalid);
        }
        let mut text = self.requested.as_ref().map_or(0, String::len);
        let mut previous: Option<&str> = None;
        for entry in &self.entries {
            // Unix filenames may include backslashes; only creation forbids them.
            if entry.name.is_empty()
                || !name_fits(&self.path, &entry.name)
                || entry.name.contains(['/', '\0'])
                || matches!(entry.name.as_str(), "." | "..")
                || entry.hidden != entry.name.starts_with('.')
                || previous.is_some_and(|previous| previous >= entry.name.as_str())
            {
                return Err(Failure::Invalid);
            }
            validate_physical(&entry.path)?;
            if !entry.symlink && !is_child_path(&entry.path, &self.path, &entry.name) {
                return Err(Failure::Invalid);
            }
            text += entry.name.len() + entry.path.len();
            previous = Some(&entry.name);
        }
        if text <= GUARANTEED_LISTING_TEXT {
            return Ok(());
        }
        measure_json(self, MAXIMUM_REPLY)
            .map(|_| ())
            .map_err(|_| Failure::Invalid)
    }
}
/// Versioned picker operations.
#[derive(Clone, Copy, Debug)]
pub enum Operation {
    /// Reveal one local directory on the serving desktop.
    Reveal,
    /// Discover verified local desktop applications for this credential.
    Apps,
    /// Discover verified file-capable local applications for an existing local file.
    FileApps,
    /// Read a cached bounded icon for a verified local application.
    AppIcon,
    /// Open an existing local directory or file in a verified local desktop application.
    OpenApp,
    /// Invoke the Host's native OS folder picker for this local credential.
    PickNative,
    /// Does this local credential have an editable Host document?
    SettingsDocument,
    /// Open the active Settings provider's document using the Host desktop.
    OpenSettings,
    /// Platform status.
    Status,
    /// Physical directory window.
    List,
    /// Single-level creation.
    Create,
}
impl Operation {
    /// Static authenticated operation descriptor.
    ///
    /// # Panics
    /// Panics only if the static operation identifiers violate their contract.
    pub fn spec(self) -> OperationSpec {
        OperationSpec {
            protocol: rsi_api_protocol::wire_contract!(),
            id: OperationId::new(
                "directory-picker",
                match self {
                    Self::Reveal => "reveal",
                    Self::Apps => "apps",
                    Self::FileApps => "file-apps",
                    Self::AppIcon => "app-icon",
                    Self::OpenApp => "open-app",
                    Self::PickNative => "pick-native",
                    Self::SettingsDocument => "settings-document",
                    Self::OpenSettings => "open-settings",
                    Self::Status => "status",
                    Self::List => "list",
                    Self::Create => "create",
                },
                match self {
                    Self::Status | Self::List | Self::Create => 2,
                    _ => 1,
                },
            )
            .expect("static operation"),
            access: OperationAccess::Credential,
            class: OperationClass::Data,
            effect: match self {
                Self::Create
                | Self::Reveal
                | Self::OpenApp
                | Self::PickNative
                | Self::OpenSettings => OperationEffect::Mutation,
                _ => OperationEffect::Read,
            },
            encoding: RequestEncoding::Json,
            maximum_request_bytes: match self {
                Self::Apps | Self::PickNative | Self::SettingsDocument | Self::OpenSettings => 16,
                Self::AppIcon => 256,
                Self::FileApps | Self::OpenApp => 32 * 1024,
                _ => 128 * 1024,
            },
            maximum_response_bytes: match self {
                Self::Reveal | Self::OpenApp | Self::SettingsDocument | Self::OpenSettings => 4096,
                Self::PickNative => 32 * 1024,
                Self::Apps | Self::FileApps => 64 * 1024,
                Self::AppIcon => 256 * 1024,
                _ => MAXIMUM_REPLY,
            },
        }
    }
}
fn validate_apps(result: &Result<Vec<LocalApp>>) -> rsi_api_protocol::Result<()> {
    if let Ok(apps) = result {
        if apps.len() > 64 {
            return Err(ApiError::Invalid("Oversized local app catalog".into()));
        }
        for app in apps {
            if validate_app_id(&app.id).is_err()
                || app.label.is_empty()
                || app.label.len() > 128
                || app.label.chars().any(char::is_control)
            {
                return Err(ApiError::Invalid("Invalid local app entry".into()));
            }
        }
    }
    Ok(())
}
/// One transport-independent client used by native and Worker applications.
#[derive(Clone, Debug)]
pub struct Client {
    api: Arc<dyn ApiClient>,
}
impl Client {
    /// Creates a typed proxy; availability is resolved when each operation is called.
    pub fn new(api: Arc<dyn ApiClient>) -> Self {
        Self { api }
    }
    async fn call<I: Serialize + Sync, O: serde::de::DeserializeOwned>(
        &self,
        operation: Operation,
        input: &I,
    ) -> rsi_api_protocol::Result<Result<O>> {
        let result =
            call_json::<_, O, Failure>(self.api.as_ref(), &operation.spec(), input).await?;
        if matches!(&result,Err(Failure::Io{message}) if message.len()>512) {
            return Err(ApiError::Invalid("Oversized directory diagnostic".into()));
        }
        Ok(result)
    }
    /// Reveals an absolute local directory through the serving Host's desktop.
    pub async fn reveal(&self, path: &str) -> rsi_api_protocol::Result<Result<()>> {
        if let Err(error) = validate_path(path) {
            return Ok(Err(error));
        }
        self.call(Operation::Reveal, &path).await
    }
    /// Lists verified local desktop applications available to the calling credential.
    pub async fn apps(&self) -> rsi_api_protocol::Result<Result<Vec<LocalApp>>> {
        let result: Result<Vec<LocalApp>> = self.call(Operation::Apps, &()).await?;
        validate_apps(&result)?;
        Ok(result)
    }
    /// Lists verified file-capable local desktop applications for an existing local file.
    pub async fn file_apps(&self, path: &str) -> rsi_api_protocol::Result<Result<Vec<LocalApp>>> {
        if let Err(error) = validate_path(path) {
            return Ok(Err(error));
        }
        let result: Result<Vec<LocalApp>> = self.call(Operation::FileApps, &path).await?;
        validate_apps(&result)?;
        Ok(result)
    }
    /// Reads a cached bounded icon for a verified local application ID.
    pub async fn app_icon(&self, app_id: &str) -> rsi_api_protocol::Result<Result<Option<AppIcon>>> {
        if let Err(error) = validate_app_id(app_id) {
            return Ok(Err(error));
        }
        let result: Result<Option<AppIcon>> = self.call(Operation::AppIcon, &app_id).await?;
        if let Ok(Some(icon)) = &result
            && icon.validate().is_err()
        {
            return Err(ApiError::Invalid("Invalid local app icon".into()));
        }
        Ok(result)
    }
    /// Invokes the Host's native OS folder picker and validates any chosen physical path.
    pub async fn pick_native(&self) -> rsi_api_protocol::Result<Result<Option<String>>> {
        let result: Result<Option<String>> = self.call(Operation::PickNative, &()).await?;
        if let Ok(Some(path)) = &result
            && validate_physical(path).is_err()
        {
            return Err(ApiError::Invalid("Invalid native picker path".into()));
        }
        Ok(result)
    }
    /// Whether the Host can open its settings for the calling credential.
    pub async fn settings_document(&self) -> rsi_api_protocol::Result<Result<bool>> {
        self.call(Operation::SettingsDocument, &()).await
    }
    /// Asks the Host to prepare and open its editable configuration.
    pub async fn open_settings(&self) -> rsi_api_protocol::Result<Result<()>> {
        self.call(Operation::OpenSettings, &()).await
    }
    /// Opens an existing absolute local directory or file in a verified local application.
    pub async fn open_app(&self, request: OpenAppRequest) -> rsi_api_protocol::Result<Result<()>> {
        if let Err(error) =
            validate_app_id(&request.app_id).and_then(|()| validate_path(&request.path))
        {
            return Ok(Err(error));
        }
        self.call(Operation::OpenApp, &request).await
    }
    /// Reads directory browsing support and grant status without filesystem access.
    pub async fn status(
        &self,
        location: ExecutionLocation,
    ) -> rsi_api_protocol::Result<Result<Status>> {
        self.call(
            Operation::Status,
            &AtLocation {
                location,
                request: (),
            },
        )
        .await
    }
    /// Reads a bounded physical window without retrying failures.
    pub async fn list(
        &self,
        location: ExecutionLocation,
        request: ListRequest,
    ) -> rsi_api_protocol::Result<Result<Listing>> {
        if let Err(error) = request.validate() {
            return Ok(Err(error));
        }
        let result: Result<Listing> = self
            .call(
                Operation::List,
                &AtLocation {
                    location,
                    request: &request,
                },
            )
            .await?;
        if let Ok(listing) = &result {
            listing
                .validate(&request)
                .map_err(|_| ApiError::Invalid("Invalid directory listing".into()))?;
        }
        Ok(result)
    }
    /// Creates once; transport uncertainty never authorizes an automatic retry.
    pub async fn create(
        &self,
        location: ExecutionLocation,
        request: CreateRequest,
    ) -> rsi_api_protocol::Result<Result<Created>> {
        if let Err(error) = request.validate() {
            return Ok(Err(error));
        }
        let result: Result<Created> = self
            .call(
                Operation::Create,
                &AtLocation {
                    location,
                    request: &request,
                },
            )
            .await?;
        if let Ok(created) = &result
            && created.validate(&request).is_err()
        {
            return Err(ApiError::OutcomeUnknown);
        }
        Ok(result)
    }
}
impl Created {
    /// Checks mutation acknowledgement against the exact submitted identity.
    pub fn validate(&self, request: &CreateRequest) -> Result<()> {
        if self.requested_parent != request.parent
            || self.name != request.name
            || validate_physical(&self.parent).is_err()
            || validate_physical(&self.path).is_err()
            || !is_child_path(&self.path, &self.parent, &self.name)
        {
            Err(Failure::OutcomeUnknown)
        } else {
            Ok(())
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn drive_reply_validation_is_independent_of_the_client_platform() {
        let request = ListRequest {
            path: Some("c:\\projects".into()),
        };
        assert!(validate_path(request.path.as_deref().unwrap()).is_ok());
        let mut value = Listing {
            requested: request.path.clone(),
            path: "C:/projects".into(),
            home: Some("C:/".into()),
            breadcrumbs: vec!["projects".into()],
            entries: vec![Entry {
                name: "project".into(),
                path: "C:/projects/project".into(),
                hidden: false,
                symlink: false,
            }],
            truncated: false,
            unrepresentable: false,
        };
        value.validate(&request).unwrap();
        value.entries[0].path = "D:/project".into();
        assert!(value.validate(&request).is_err());
        for invalid in [
            "C:relative",
            "//server/share",
            "\\\\server\\share",
            "\\\\?\\C:\\",
        ] {
            assert!(validate_path(invalid).is_err());
        }
        for invalid in [
            "c:/projects",
            "C:\\projects",
            "C:/../projects",
            "C://projects",
        ] {
            assert!(validate_physical(invalid).is_err());
        }
    }
    fn listing() -> Listing {
        Listing {
            requested: Some("/alias".into()),
            path: "/physical".into(),
            home: Some("/".into()),
            breadcrumbs: vec!["physical".into()],
            entries: vec![
                Entry {
                    name: ".hidden".into(),
                    path: "/physical/.hidden".into(),
                    hidden: true,
                    symlink: false,
                },
                Entry {
                    name: "link".into(),
                    path: "/elsewhere".into(),
                    hidden: false,
                    symlink: true,
                },
            ],
            truncated: false,
            unrepresentable: false,
        }
    }
    #[test]
    fn remote_windows_reject_false_identity_order_and_physical_paths() {
        let request = ListRequest {
            path: Some("/alias".into()),
        };
        let valid = listing();
        assert_eq!(valid.validate(&request), Ok(()));
        for damage in 0..8 {
            let mut value = valid.clone();
            match damage {
                0 => value.requested = None,
                1 => value.entries.reverse(),
                2 => value.entries[0].hidden = false,
                3 => value.entries[0].path = "/elsewhere".into(),
                4 => value.entries[1].path = "/elsewhere/../secret".into(),
                5 => value.breadcrumbs.clear(),
                6 => value.entries.push(value.entries[1].clone()),
                _ => value.home = Some("//physical".into()),
            }
            assert_eq!(
                value.validate(&request),
                Err(Failure::Invalid),
                "damage {damage}"
            );
        }
    }
    #[test]
    fn remote_windows_enforce_count_and_encoded_bytes_independently() {
        let request = ListRequest {
            path: Some("/alias".into()),
        };
        let mut value = listing();
        value.entries = (0..=MAXIMUM_ENTRIES)
            .map(|index| Entry {
                name: format!("{index:04}"),
                path: "/target".into(),
                hidden: false,
                symlink: true,
            })
            .collect();
        assert_eq!(value.validate(&request), Err(Failure::Invalid));
        value.entries.pop();
        assert_eq!(value.validate(&request), Ok(()));
        for entry in &mut value.entries {
            entry.path = format!("/{}", "a".repeat(2200));
        }
        assert_eq!(value.validate(&request), Err(Failure::Invalid));
    }
    #[test]
    fn component_limits_follow_the_target_parent() {
        let request = ListRequest { path: None };
        for (parent, valid, invalid) in [
            ("/", "界".repeat(85), "界".repeat(86)),
            ("D:/", "界".repeat(255), "界".repeat(256)),
            ("C:/", format!("{}a", "🎨".repeat(127)), "🎨".repeat(128)),
        ] {
            for (name, expected) in [(valid, Ok(())), (invalid, Err(Failure::Invalid))] {
                let create = CreateRequest {
                    parent: parent.into(),
                    name: name.clone(),
                };
                assert_eq!(create.validate(), expected);
                let value = Listing {
                    path: parent.into(),
                    entries: vec![Entry {
                        path: format!("{parent}{name}"),
                        name,
                        hidden: false,
                        symlink: false,
                    }],
                    requested: None,
                    home: None,
                    breadcrumbs: vec![],
                    truncated: false,
                    unrepresentable: false,
                };
                assert_eq!(value.validate(&request), expected);
            }
        }
    }

    #[test]
    fn creation_names_never_allow_multiple_components_or_empty_targets() {
        let validate_name = |name: &str| {
            CreateRequest {
                parent: "/".into(),
                name: name.into(),
            }
            .validate()
        };
        for name in ["", ".", "..", "a/b", "a\\b", "a\0b"] {
            assert_eq!(validate_name(name), Err(Failure::Invalid));
        }
        assert_eq!(validate_name(&"界".repeat(86)), Err(Failure::Invalid));
        assert_eq!(validate_name("My folder"), Ok(()));
        assert_eq!(validate_name(".hidden"), Ok(()));
    }
    #[test]
    fn a_child_of_either_platform_root_must_have_one_matching_component() {
        for root in ["/", "C:/"] {
            let name = "项目";
            let path = format!("{root}{name}");
            assert!(is_child_path(&path, root, name));
            assert!(!is_child_path(&format!("{root}nested/{name}"), root, name));
            assert!(!is_child_path(&path, root, "other"));
        }
    }
    #[test]
    fn guaranteed_window_covers_json_escaping_and_all_separators() {
        let mut value = listing();
        let text = "\u{1}";
        value.path = format!("/{}", text.repeat(MAXIMUM_PATH - 1));
        value.home = Some(value.path.clone());
        value.requested = Some(value.path.clone());
        value.breadcrumbs = path_components(&value.path);
        let mut left = GUARANTEED_LISTING_TEXT - MAXIMUM_PATH;
        value.entries = (0..MAXIMUM_ENTRIES)
            .map(|index| {
                let length = left / (MAXIMUM_ENTRIES - index);
                let name = format!("{index:04}");
                let path = format!("/{}", text.repeat(length - name.len() - 1));
                left -= length;
                Entry {
                    name,
                    path,
                    hidden: false,
                    symlink: true,
                }
            })
            .collect();
        let request = ListRequest {
            path: value.requested.clone(),
        };
        assert_eq!(left, 0);
        assert_eq!(value.validate(&request), Ok(()));
        assert!(serde_json::to_vec(&value).unwrap().len() <= MAXIMUM_REPLY);
        value.path = format!("{}x", "/\u{1}".repeat(MAXIMUM_PATH / 2 - 1));
        value.breadcrumbs = path_components(&value.path);
        value.entries[0].path.push('\\');
        assert_eq!(value.validate(&request), Ok(()));
        assert!(serde_json::to_vec(&value).unwrap().len() <= MAXIMUM_REPLY);
    }
    #[test]
    fn remote_window_accepts_the_last_encoded_byte() {
        let mut value = listing();
        let request = ListRequest {
            path: value.requested.clone(),
        };
        let target = format!("/{}", "a".repeat(MAXIMUM_PATH - 1));
        value.entries = (0..MAXIMUM_REPLY / MAXIMUM_PATH)
            .map(|i| Entry {
                name: format!("row-{i:04}"),
                path: target.clone(),
                hidden: false,
                symlink: true,
            })
            .collect();
        let excess = serde_json::to_vec(&value).unwrap().len() - MAXIMUM_REPLY;
        value
            .entries
            .last_mut()
            .unwrap()
            .path
            .truncate(MAXIMUM_PATH - excess);
        assert_eq!(value.validate(&request), Ok(()));
        value.entries.last_mut().unwrap().path.push('x');
        assert_eq!(value.validate(&request), Err(Failure::Invalid));
    }
    #[test]
    fn directory_grants_apply_to_the_actual_cookie_device() {
        for op in [Operation::Status, Operation::List, Operation::Create] {
            assert_eq!(op.spec().access, OperationAccess::Credential);
        }
    }

    #[test]
    fn local_app_operations_validate_ids_and_use_credential_access() {
        assert_eq!(validate_app_id("vscode"), Ok(()));
        assert_eq!(validate_app_id("file-manager"), Ok(()));
        for invalid in ["", "VSCode", "bad/id", "bad id", &"a".repeat(65)] {
            assert_eq!(validate_app_id(invalid), Err(Failure::Invalid));
        }
        let apps = Operation::Apps.spec();
        assert_eq!(apps.id.name(), "apps");
        assert_eq!(apps.id.version(), 1);
        assert_eq!(apps.access, OperationAccess::Credential);
        assert_eq!(apps.effect, OperationEffect::Read);
        let document = Operation::SettingsDocument.spec();
        assert_eq!(document.id.name(), "settings-document");
        assert_eq!(document.id.version(), 1);
        assert_eq!(document.access, OperationAccess::Credential);
        assert_eq!(document.effect, OperationEffect::Read);
        let settings = Operation::OpenSettings.spec();
        assert_eq!(settings.id.name(), "open-settings");
        assert_eq!(settings.id.version(), 1);
        assert_eq!(settings.access, OperationAccess::Credential);
        assert_eq!(settings.effect, OperationEffect::Mutation);
        let open = Operation::OpenApp.spec();
        assert_eq!(open.id.name(), "open-app");
        assert_eq!(open.id.version(), 1);
        assert_eq!(open.access, OperationAccess::Credential);
        assert_eq!(open.effect, OperationEffect::Mutation);
    }
}
/// Nominal client capability.
#[derive(Debug)]
pub struct ClientContract;
impl LocalContract for ClientContract {
    const KEY: &'static str = "rsi.directory-picker.client";
    type Service = Client;
}
/// Ordinary shared API client plugin.
#[derive(Clone, Debug, Default)]
pub struct ClientFactory;
#[async_trait]
impl PluginFactory for ClientFactory {
    fn prepare(&self, config: &ConfigValue) -> rsi_meta::Result<PreparedActivation> {
        if !config.is_null() {
            return Err(MetaError::InvalidInput(
                "Directory client config must be null".into(),
            ));
        }
        Ok(PreparedActivation::unchanged().requiring_local::<ApiClientContract>())
    }
    async fn activate(&self, plan: ActivationPlan) -> rsi_meta::Result<()> {
        let client = Client::new(plan.local::<ApiClientContract>()?);
        let supply = plan
            .context()
            .provide_local::<ClientContract>(Arc::new(client))?;
        plan.defer(
            "withdraw directory client",
            Box::new(move || {
                Box::pin(async move {
                    drop(supply);
                    Ok(())
                })
            }),
        )
    }
}

/// Generated descriptor for admission before using this interface.
pub fn protocol_descriptor() -> rsi_api_protocol::ProtocolDescriptor {
    rsi_api_protocol::wire_contract!()
}
