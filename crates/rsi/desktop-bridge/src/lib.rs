//! Narrow native conveniences for the ordinary Web document.
#![deny(unsafe_code)]
#![warn(missing_docs)]

mod guest;
pub use guest::{guest_url, is_host_endpoint};
use rsi_api_protocol::ProtocolDescriptor;
use rsi_session_protocol::export::ExportEvent;
pub use rsi_workspace_protocol::WorkspaceId;
use serde::{Deserialize, Serialize};

/// Maximum JSON request payload over the Desktop native bridge.
pub const MAX_REQUEST: usize = 16 * 1024 * 1024;
/// Maximum UTF-8 clipboard content.
pub const MAX_CLIPBOARD: usize = 16 * 1024 * 1024;

/// Exact interface offered by this native bridge.
pub fn protocol_descriptor() -> ProtocolDescriptor {
    rsi_api_protocol::wire_contract!()
}

/// Checks the actual document before creating a native window.
///
/// # Errors
/// Names both package interfaces when an explicit update is required.
pub fn admit_frontend(actual: Option<&ProtocolDescriptor>) -> Result<(), String> {
    let expected = protocol_descriptor();
    if actual == Some(&expected) {
        return Ok(());
    }
    let actual = actual.map_or_else(
        || "missing".to_owned(),
        |value| format!("{} v{}", value.name, value.version),
    );
    Err(format!(
        "Web bundle declares {actual}; Desktop requires {} v{}. Update the Web or Desktop package before launching.",
        expected.name, expected.version
    ))
}

/// Descriptor-fenced document request.
#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Request {
    /// Required interface, independent of native executable identity.
    pub protocol: ProtocolDescriptor,
    /// Explicit native operation.
    pub operation: Operation,
}

/// Theme selection for native window chrome.
#[derive(Debug, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum WindowTheme {
    /// Follow the operating system.
    System,
    /// Light appearance.
    Light,
    /// Dark appearance.
    Dark,
}

/// Fixed native menu definitions.
#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum MenuKind {
    /// Workbench navigation and Desktop quit.
    Application,
    /// Native text selection and editing.
    Edit,
    /// Terminal selection and clipboard without synthetic control keys.
    Terminal,
}

/// Locale for native menus.
#[derive(Clone, Copy, Debug, Deserialize, Serialize)]
pub enum MenuLocale {
    /// English.
    #[serde(rename = "en")]
    English,
    /// Simplified Chinese.
    #[serde(rename = "zh-CN")]
    Chinese,
    /// Japanese.
    #[serde(rename = "ja")]
    Japanese,
    /// Spanish.
    #[serde(rename = "es")]
    Spanish,
    /// French.
    #[serde(rename = "fr")]
    French,
    /// German.
    #[serde(rename = "de")]
    German,
    /// Russian.
    #[serde(rename = "ru")]
    Russian,
    /// Portuguese.
    #[serde(rename = "pt")]
    Portuguese,
}

/// Selection of the destination authority for an original file.
#[derive(Debug, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum FileSaveMode {
    /// Reserve a fresh name in the user's Downloads directory.
    Download,
    /// Pick the destination before requesting the source file.
    SaveAs,
}

/// Read selector only. The native host supplies the origin and browser cookie.
#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct SessionFile {
    /// Session being viewed.
    pub target: rsi_session_protocol::SessionId,
    /// Exact relative path from the Files view.
    pub path: rsi_files_protocol::RelativePath,
    /// Host pinned by the Session.
    pub location: rsi_execution_protocol::ExecutionLocation,
    /// Expected connected browser device.
    pub device: rsi_api_protocol::DeviceId,
}

/// Physical bounds in the workbench's client area.
#[derive(Clone, Copy, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct BrowserBounds {
    /// Horizontal offset.
    pub x: u16,
    /// Vertical offset.
    pub y: u16,
    /// Visible width.
    pub width: u16,
    /// Visible height.
    pub height: u16,
}

/// Initial or recovered native guest settings.
#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct BrowserSetup {
    /// Absent while obscured.
    pub bounds: Option<BrowserBounds>,
    /// Active application bindings from the main document.
    pub shortcuts: Vec<String>,
    /// Shortcut capture in the main document suspends guest forwarding.
    pub recording: bool,
}

/// Workbench-owned navigation and positioning of one native browser tab.
#[derive(Debug, Deserialize, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum BrowserAction {
    /// Load a URL, creating the guest on demand.
    Open {
        /// Opaque data partition identity, never a native path.
        workspace: WorkspaceId,
        /// Destination subject to the same policy as later navigations.
        url: String,
        /// Required to create or recover a guest.
        setup: Option<BrowserSetup>,
    },
    /// Replace accelerators for the open guest.
    Shortcuts {
        /// Current physical key bindings.
        bindings: Vec<String>,
        /// Current recording state of the shortcut editor.
        recording: bool,
    },
    /// Reposition the child, or hide it while the viewport is covered.
    Layout {
        /// Absent while obscured.
        bounds: Option<BrowserBounds>,
    },
    /// Return to the previous native history entry.
    Back {},
    /// Advance to the next native history entry.
    Forward {},
    /// Reload the current page.
    Reload {},
    /// Open a reviewed address in the system browser.
    External {
        /// HTTP(S) destination.
        url: String,
    },
    /// Release the guest without running a site-controlled close prompt.
    Close {},
}

/// No variant accepts a native destination path.
#[derive(Debug, Deserialize, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Operation {
    /// Checks compatibility before native document actions.
    Hello {},
    /// Control a native child browser.
    Browser {
        /// Document-local tab identity.
        tab: u32,
        /// Requested native action.
        action: BrowserAction,
    },
    /// Applies a change to tray visibility or menu language.
    SetTray {
        /// Whether the user wants a tray entry.
        enabled: bool,
        /// Language for the Show and Quit actions.
        locale: MenuLocale,
    },
    /// Updates native chrome without committing another preference.
    SetTheme {
        /// Accepted workbench theme.
        theme: WindowTheme,
    },
    /// Stream a Session file to Downloads or a native chooser destination.
    FileSave {
        /// A single suggested leaf name.
        name: String,
        /// Where the native shell should save the file.
        mode: FileSaveMode,
        /// Session object to read after choosing a destination.
        source: SessionFile,
    },
    /// Offer an isolated copy of a Session file to a native drop target.
    FileDragOut {
        /// A single suggested leaf name.
        name: String,
        /// The file to stage privately before native handoff.
        source: SessionFile,
    },
    /// Ask the operating system to select local files.
    PickLocalFiles {},
    /// Obtain system details for an editable feedback note.
    DeviceInfo {},
    /// Minimize the main window.
    Minimize {},
    /// Use the main window close policy including optional tray hiding.
    CloseWindow {},
    /// Quit Desktop, draining native work even when the tray is enabled.
    RequestClose {},
    /// Writes bounded UTF-8 text; never reads the clipboard.
    Clipboard {
        /// Text to copy.
        text: String,
    },
    /// Reserves a save dialog and verified streaming sink.
    ExportOpen {
        /// Validated Start event supplies the filename hint.
        event: ExportEvent,
    },
    /// Delivers one event with backpressure.
    ExportWrite {
        /// Native reservation.
        token: String,
        /// Existing export framing.
        event: ExportEvent,
    },
    /// Declares EOF and awaits the actual atomic persistence result.
    ExportFinish {
        /// Native reservation.
        token: String,
    },
    /// Cancels a reservation before commit admission.
    ExportCancel {
        /// Native reservation.
        token: String,
    },
    /// Completes or cancels the currently pending close attempt.
    Close {
        /// Exact native close attempt.
        attempt: u64,
        /// True only after draft and Worker disposal completed.
        ready: bool,
    },
    /// Opens one native OS folder chooser owned by the main window.
    PickDirectory {},
    /// Reads bounded clipboard image data on a non-main blocking thread as PNG.
    ReadClipboardImage {},
    /// Displays a native menu on Linux and Windows without accepting an item selection.
    Menu {
        /// Which fixed set of menu items to offer.
        menu: MenuKind,
        /// Horizontal anchor in physical client pixels.
        x: u16,
        /// Vertical anchor in physical client pixels.
        y: u16,
        /// User interface language.
        locale: MenuLocale,
    },
    /// Initiates native window dragging from a non-interactive titlebar region.
    StartWindowDrag {},
    /// Toggles native main-window maximize state from a titlebar double-click.
    ToggleMaximize {},
}

/// Bounds bytes and checks the exact interface before an operation is admitted.
///
/// # Errors
/// Returns a non-secret categorical validation failure.
pub fn decode(source: &[u8]) -> Result<Operation, &'static str> {
    if source.len() > MAX_REQUEST {
        return Err("Desktop request exceeds its bound");
    }
    let request: Request = serde_json::from_slice(source).map_err(|_| "Invalid Desktop request")?;
    if request.protocol != protocol_descriptor() {
        return Err("Desktop bridge interface mismatch");
    }
    match &request.operation {
        Operation::FileDragOut { name, source } | Operation::FileSave { name, source, .. }
            if source.path.as_bytes().is_empty()
                || name.is_empty()
                || name.len() > rsi_files_protocol::MAXIMUM_FILE_PATH_BYTES
                || (cfg!(windows) && name.contains(':'))
                || name.contains(['/', '\\', '\0'])
                || matches!(name.as_str(), "." | "..") =>
        {
            Err("Invalid Desktop file name")
        }
        Operation::Clipboard { text } if text.len() > MAX_CLIPBOARD => {
            Err("Clipboard text exceeds 16 MiB")
        }
        Operation::ExportWrite { token, .. }
        | Operation::ExportFinish { token }
        | Operation::ExportCancel { token }
            if token.len() != 64 || !token.bytes().all(|c| c.is_ascii_hexdigit()) =>
        {
            Err("Invalid native file token")
        }
        _ => Ok(request.operation),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn javascript_request_corpus_matches_the_rust_decoder() {
        let cases: Vec<serde_json::Value> =
            serde_json::from_str(include_str!("../conformance.json")).unwrap();
        for case in cases {
            let source = serde_json::json!({"protocol":protocol_descriptor(), "operation":case["operation"]}).to_string();
            let decoded = decode(source.as_bytes());
            assert_eq!(
                decoded.is_ok(),
                case["valid"].as_bool().unwrap(),
                "{}",
                case["name"]
            );
            if let Ok(operation) = decoded {
                assert_eq!(serde_json::to_value(operation).unwrap(), case["operation"]);
            }
        }
    }
    #[test]
    fn frontend_admission_is_independent_of_package_digest() {
        let expected = protocol_descriptor();
        assert!(admit_frontend(Some(&expected)).is_ok());
        let mut next = expected.clone();
        next.version += 1;
        let error = admit_frontend(Some(&next)).unwrap_err();
        assert!(error.contains("Web") && error.contains("Desktop"));
        assert!(admit_frontend(None).is_err());
    }
    #[test]
    fn rejects_unknown_fields_and_interface_drift_before_operations() {
        let mut request = serde_json::to_value(Request {
            protocol: protocol_descriptor(),
            operation: Operation::Hello {},
        })
        .unwrap();
        request["operation"]["extra"] = true.into();
        assert!(decode(request.to_string().as_bytes()).is_err());
        request["operation"] = serde_json::json!({"kind":"hello"});
        request["protocol"]["version"] = 999.into();
        assert!(decode(request.to_string().as_bytes()).is_err());
        assert!(decode(&vec![b' '; MAX_REQUEST + 1]).is_err());
    }
}
