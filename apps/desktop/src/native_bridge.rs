use crate::clipboard::{self, Action as Clipboard};
use rsi_desktop_bridge::Operation;
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, Ordering},
};
use tauri::{AppHandle, DragDropEvent, Manager as _, Url, Webview};
use tauri_plugin_dialog::DialogExt as _;
use tokio::sync::oneshot;
use tokio_util::{sync::CancellationToken, task::TaskTracker};

const MAX_DROPPED_FILES: usize = 64;

pub(super) struct Bridge {
    pub origin: Url,
    package: Option<rsi_packages::PackageLease>,
    token: [u8; 32],
    pub stop: CancellationToken,
    pub finished: CancellationToken,
    pub failed: AtomicBool,
    #[cfg(target_os = "linux")]
    pub tray_requested: AtomicBool,
    pub tasks: TaskTracker,
    pub clipboard: rsi_counters::Mutex<Option<arboard::Clipboard>>,
    pub exports: Arc<crate::save::Exports>,
    runtime: tokio::runtime::Handle,
    close: Mutex<CloseState>,
    slots: tokio::sync::Semaphore,
    directory_picker_busy: AtomicBool,
}

struct FlagGuard<'a>(&'a AtomicBool);
impl Drop for FlagGuard<'_> {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}

#[derive(Default)]
struct CloseState {
    ready: bool,
    recovering: bool,
    next: u64,
    active: Option<(u64, CancellationToken)>,
}
impl CloseState {
    fn begin(&mut self) -> Option<(u64, CancellationToken)> {
        if self.active.is_some() {
            return None;
        }
        self.next = self.next.checked_add(1)?;
        let attempt = (self.next, CancellationToken::new());
        self.active = Some(attempt.clone());
        Some(attempt)
    }
    fn ready(&mut self) -> (bool, Option<u64>) {
        if std::mem::replace(&mut self.ready, true) {
            return (false, None);
        }
        let reopen = std::mem::take(&mut self.recovering);
        (reopen, self.active.as_ref().map(|(attempt, _)| *attempt))
    }
    fn acknowledge(&mut self, attempt: u64) -> Result<(), String> {
        if self.active.as_ref().is_none_or(|value| value.0 != attempt) {
            return Err("Stale native close attempt".into());
        }
        self.active.take().expect("checked").1.cancel();
        Ok(())
    }
}
impl Bridge {
    pub fn new(
        origin: Url,
        runtime: tokio::runtime::Handle,
        package: Option<rsi_packages::PackageLease>,
    ) -> Self {
        let mut bridge_token = [0_u8; 32];
        getrandom::fill(&mut bridge_token).expect("CSPRNG Desktop bridge token");
        Self {
            origin,
            package,
            token: bridge_token,
            stop: CancellationToken::new(),
            finished: CancellationToken::new(),
            failed: AtomicBool::new(false),
            #[cfg(target_os = "linux")]
            tray_requested: AtomicBool::new(false),
            tasks: TaskTracker::new(),
            clipboard: rsi_counters::Mutex::new(None),
            exports: Arc::new(crate::save::Exports::default()),
            runtime,
            close: Mutex::default(),
            slots: tokio::sync::Semaphore::new(8),
            directory_picker_busy: AtomicBool::new(false),
        }
    }
    fn greeting(&self, reopen: bool) -> serde_json::Value {
        let package = self.package.as_ref();
        let version = package.map_or(env!("CARGO_PKG_VERSION"), |lease| {
            lease.manifest().version.as_str()
        });
        let identity = package.map(|lease| {
            serde_json::json!({
                "name": lease.manifest().name,
                "digest": lease.digest(),
            })
        });
        serde_json::json!({"reopen":reopen, "desktop":{"version":version, "package":identity}})
    }

    pub fn initialization_script(&self) -> String {
        format!(
            r"
            if (window === window.top && location.origin === '{}') {{
                const invoke = window.__TAURI_INTERNALS__.invoke;
                const encoder = new TextEncoder();
                const options = {{ headers: {{ 'x-rsi-bridge': '{}' }} }};
                Object.defineProperty(window, '__RSI_DESKTOP__', {{ value: true }});
                Object.defineProperty(window, '__RSI_DESKTOP_INVOKE__', {{
                    value(payload) {{
                        return invoke('rsi_bridge', encoder.encode(payload), options);
                    }}
                }});
            }}
        ",
            self.origin.origin().ascii_serialization(),
            hex::encode(self.token)
        )
    }
    #[cfg(any(target_os = "linux", windows))]
    pub fn begin_recovery(&self) -> bool {
        let mut state = self.close.lock().expect("close state");
        if self.stop.is_cancelled() || state.active.is_some() || state.recovering {
            self.stop.cancel();
            return false;
        }
        state.recovering = true;
        state.ready = false;
        true
    }

    #[cfg(any(target_os = "linux", windows))]
    pub fn in_recovery(&self) -> bool {
        self.close.lock().expect("close state").recovering
    }

    pub fn request_close(self: &Arc<Self>, app: &AppHandle) {
        let mut close = self.close.lock().expect("close state");
        if self.stop.is_cancelled() {
            return;
        }
        if close.recovering {
            self.stop.cancel();
            return;
        }
        let Some((attempt, cancelled)) = close.begin() else {
            return;
        };
        if close.ready {
            self.deliver_close(app, attempt);
        }
        self.watch_close(cancelled);
    }
    fn deliver_close(&self, app: &AppHandle, attempt: u64) {
        let script = format!(
            "window.dispatchEvent(new CustomEvent('rsi-native-close',{{detail:{attempt}}}))"
        );
        if app
            .get_webview_window("main")
            .is_none_or(|window| window.eval(script).is_err())
        {
            self.failed.store(true, Ordering::Release);
            self.stop.cancel();
        }
    }
    fn watch_close(self: &Arc<Self>, cancelled: CancellationToken) {
        let owner = self.clone();
        self.tasks.spawn_on(
            async move {
                tokio::select! { biased;
                    () = owner.stop.cancelled() => {},
                    () = cancelled.cancelled() => {},
                    () = tokio::time::sleep(std::time::Duration::from_secs(30)) => {
                        eprintln!("desktop: document drain timed out");
                        owner.failed.store(true, Ordering::Release);
                        owner.stop.cancel();
                    },
                }
            },
            &self.runtime,
        );
    }
    pub async fn drain(&self) {
        {
            let _close = self.close.lock().expect("close state");
            self.tasks.close();
        }
        self.exports.shutdown().await;
        self.tasks.wait().await;
        self.clipboard.lock().expect("clipboard").take();
    }
}
pub(super) fn admits_root(expected: &Url, actual: &Url) -> bool {
    admits_navigation(expected, actual)
        && matches!(
            actual.path(),
            "/" | "/index.html" | "/document/" | "/document/index.html" | "/document/view"
        )
}

pub(super) fn verify_bridge_token(expected: &[u8; 32], candidate_hex: &str) -> bool {
    if candidate_hex.len() != 64 {
        return false;
    }
    let mut decoded = [0_u8; 32];
    if hex::decode_to_slice(candidate_hex, &mut decoded).is_err() {
        return false;
    }
    let mut diff = 0_u8;
    for (a, b) in expected.iter().zip(decoded.iter()) {
        diff |= a ^ b;
    }
    diff == 0
}

pub(super) fn admits_navigation(expected: &Url, actual: &Url) -> bool {
    actual.origin() == expected.origin()
        && actual.username().is_empty()
        && actual.password().is_none()
}

#[tauri::command]
#[expect(
    clippy::too_many_lines,
    reason = "Dispatches the closed desktop bridge operation table after one top-frame origin and CSPRNG token gate."
)]
pub(super) async fn rsi_bridge(
    request: tauri::ipc::Request<'_>,
    webview: Webview,
    owner: tauri::State<'_, Arc<Bridge>>,
) -> Result<serde_json::Value, String> {
    // Tauri capabilities admit an Origin, not an invoking document path. Preview and
    // sandbox frames are isolated by their mandatory HTTP sandbox CSP (opaque Origin)
    // and further fenced by the top-frame CSPRNG bridge token verified before decoding.
    if webview.label() != "main"
        || !admits_root(&owner.origin, &webview.url().map_err(crate::error)?)
        || !request
            .headers()
            .get("x-rsi-bridge")
            .and_then(|v| v.to_str().ok())
            .is_some_and(|token| verify_bridge_token(&owner.token, token))
    {
        return Err("Desktop bridge is restricted to the current main document".into());
    }
    let tauri::ipc::InvokeBody::Raw(payload) = request.body() else {
        return Err("Desktop bridge requires raw request bytes".into());
    };
    let operation = rsi_desktop_bridge::decode(payload).map_err(str::to_owned)?;
    let _slot = owner
        .slots
        .try_acquire()
        .map_err(|_| "Desktop bridge is busy")?;
    if owner.stop.is_cancelled() {
        return Err("Desktop is closing".into());
    }
    let app = webview.app_handle();
    match operation {
        Operation::Hello {} => {
            if webview.window().is_fullscreen().unwrap_or(false) {
                let _ = webview
                    .eval("document.documentElement.toggleAttribute('data-fullscreen',true)");
            }
            let (reopen, attempt) = owner.close.lock().expect("close state").ready();
            if let Some(attempt) = attempt {
                owner.deliver_close(app, attempt);
            }
            return Ok(owner.greeting(reopen));
        }
        Operation::Browser { tab, action } => {
            #[cfg(any(target_os = "linux", windows))]
            crate::webview_browser::dispatch(&webview, &owner.origin, tab, action).await?;
            #[cfg(not(any(target_os = "linux", windows)))]
            {
                let _ = (tab, action);
                return Err("Native browser is unavailable".into());
            }
        }
        Operation::FileSave { name, mode, source } => {
            return crate::save::save_file(&owner, &webview, &name, mode, &source).await;
        }
        Operation::FileDragOut { name, source } => {
            return crate::drag_out::start(&owner, &webview, &name, &source).await;
        }
        Operation::PickLocalFiles {} => {
            let window = webview.window();
            let (selected, selection) = oneshot::channel();
            app.dialog()
                .file()
                .set_parent(&window)
                .pick_files(move |paths| {
                    let _ = selected.send(paths);
                });
            let paths = tokio::select! {
                biased;
                () = owner.stop.cancelled() => return Err("Desktop is closing".into()),
                paths = selection => paths.map_err(|_| "Native file dialog closed")?,
            };
            let paths = paths
                .unwrap_or_default()
                .into_iter()
                .take(MAX_DROPPED_FILES)
                .map(|path| path.into_path().map_err(crate::error))
                .collect::<Result<Vec<_>, _>>()?;
            return Ok(serde_json::Value::Array(collect_entries(&paths)));
        }
        Operation::DeviceInfo {} => {
            return Ok(serde_json::Value::String(crate::device_info::read()));
        }
        Operation::RequestClose {} => owner.request_close(app),
        Operation::CloseWindow {} => webview.window().close().map_err(crate::error)?,
        Operation::Minimize {} => webview.window().minimize().map_err(crate::error)?,
        Operation::SetTray { enabled, locale } => {
            #[cfg(target_os = "linux")]
            owner.tray_requested.store(enabled, Ordering::Relaxed);
            crate::tray::set(app, enabled, locale).await?;
        }
        Operation::SetTheme { theme } => {
            use rsi_desktop_bridge::WindowTheme;
            webview
                .window()
                .set_theme(match theme {
                    WindowTheme::System => None,
                    WindowTheme::Light => Some(tauri::Theme::Light),
                    WindowTheme::Dark => Some(tauri::Theme::Dark),
                })
                .map_err(crate::error)?;
        }
        Operation::Clipboard { text } => {
            return clipboard::run(&owner, Clipboard::Write(text)).await;
        }
        Operation::ExportOpen { event } => return owner.exports.open(app.clone(), event).await,
        Operation::ExportWrite { token, event } => owner.exports.write(&token, event).await?,
        Operation::ExportFinish { token } => return owner.exports.finish(&token).await,
        Operation::ExportCancel { token } => owner.exports.cancel(&token),
        Operation::Close { attempt, ready } => {
            owner
                .close
                .lock()
                .expect("close state")
                .acknowledge(attempt)?;
            if ready {
                owner.stop.cancel();
            }
        }
        Operation::PickDirectory {} => {
            if owner
                .directory_picker_busy
                .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
                .is_err()
            {
                return Err("A native directory chooser is already open".into());
            }
            let _picker_guard = FlagGuard(&owner.directory_picker_busy);
            let window = webview.window();
            let (selected, selection) = oneshot::channel();
            let mut dialog = app
                .dialog()
                .file()
                .set_parent(&window)
                .set_title("Select workspace folder");
            if let Some(default_dir) = std::env::var_os("HOME")
                .or_else(|| std::env::var_os("USERPROFILE"))
                .map(std::path::PathBuf::from)
                .filter(|dir| dir.is_dir())
                .or_else(|| std::env::current_dir().ok().filter(|dir| dir.is_dir()))
            {
                dialog = dialog.set_directory(default_dir);
            }
            dialog.pick_folder(move |path| {
                let _ = selected.send(path);
            });
            let picked = tokio::select! { biased;
                () = owner.stop.cancelled() => return Err("Desktop is closing".into()),
                path = selection => path.map_err(|_| "Native directory dialog closed".to_owned())?,
            };
            let Some(file_path) = picked else {
                return Ok(serde_json::json!({ "path": serde_json::Value::Null }));
            };
            let path = file_path.into_path().map_err(crate::error)?;
            if !std::fs::metadata(&path).is_ok_and(|meta| meta.is_dir()) {
                return Err("Selected path is not an accessible directory".into());
            }
            let utf8 = path
                .to_str()
                .ok_or_else(|| "Selected directory path is not valid UTF-8".to_owned())?;
            return Ok(serde_json::json!({ "path": utf8 }));
        }
        Operation::ReadClipboardImage {} => {
            return clipboard::run(&owner, Clipboard::ReadImage).await;
        }
        #[cfg(any(windows, target_os = "linux"))]
        Operation::Menu { menu, x, y, locale } => {
            let choice = crate::menu::show(&webview, menu, x, y, locale).await?;
            match choice {
                Some("quit") => owner.request_close(app),
                Some("paste") => return clipboard::run(&owner, Clipboard::Paste).await,
                _ => return Ok(serde_json::json!(choice)),
            }
        }
        #[cfg(not(any(windows, target_os = "linux")))]
        Operation::Menu { .. } => return Err("Native menus require Linux or Windows".into()),
        Operation::StartWindowDrag {} => {
            webview.window().start_dragging().map_err(crate::error)?;
            return Ok(serde_json::json!({ "ok": true }));
        }
        Operation::ToggleMaximize {} => {
            let window = webview.window();
            if window.is_maximized().map_err(crate::error)? {
                window.unmaximize().map_err(crate::error)?;
            } else {
                window.maximize().map_err(crate::error)?;
            }
            return Ok(serde_json::json!({ "ok": true }));
        }
    }
    Ok(serde_json::Value::Null)
}

pub(super) fn dispatch_file_drop(owner: &Bridge, app: &AppHandle, event: &DragDropEvent) {
    let Some(window) = app.get_webview_window("main") else {
        return;
    };
    if !window
        .url()
        .is_ok_and(|url| admits_root(&owner.origin, &url))
    {
        return;
    }
    let detail = project_drag_drop_event(event);
    rsi_counters::observe!(Serialization);
    let Ok(detail_json) = serde_json::to_string(&detail) else {
        return;
    };
    let script = format!(
        "window.dispatchEvent(new CustomEvent('rsi-native-file-drop',{{detail:{detail_json}}}))"
    );
    let _ = window.eval(script);
}

fn collect_entries(paths: &[std::path::PathBuf]) -> Vec<serde_json::Value> {
    paths
        .iter()
        .take(MAX_DROPPED_FILES)
        .filter_map(|path| {
            let utf8 = path.to_str()?;
            let name = path
                .file_name()
                .and_then(|value| value.to_str())
                .unwrap_or(utf8);
            let is_directory = std::fs::symlink_metadata(path).is_ok_and(|meta| meta.is_dir());
            Some(serde_json::json!({
                "path": utf8,
                "name": name,
                "is_directory": is_directory,
            }))
        })
        .collect()
}

fn project_drag_drop_event(event: &DragDropEvent) -> serde_json::Value {
    match event {
        DragDropEvent::Enter { paths, position } => serde_json::json!({
            "phase": "enter",
            "position": { "x": position.x, "y": position.y },
            "entries": collect_entries(paths),
        }),
        DragDropEvent::Over { position } => serde_json::json!({
            "phase": "over",
            "position": { "x": position.x, "y": position.y },
            "entries": [],
        }),
        DragDropEvent::Drop { paths, position } => serde_json::json!({
            "phase": "drop",
            "position": { "x": position.x, "y": position.y },
            "entries": collect_entries(paths),
        }),
        _ => serde_json::json!({
            "phase": "leave",
            "position": serde_json::Value::Null,
            "entries": [],
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn direct_build_has_a_version_but_no_selected_package() {
        let bridge = Bridge::new(
            Url::parse("http://127.0.0.1:1234/").unwrap(),
            tokio::runtime::Handle::current(),
            None,
        );
        assert_eq!(
            bridge.greeting(true),
            serde_json::json!({
                "reopen": true,
                "desktop": {"version":env!("CARGO_PKG_VERSION"),"package":null}
            })
        );
        assert!(bridge.clipboard.lock().unwrap().is_none());
    }

    #[test]
    fn close_observer_can_start_outside_a_tokio_runtime_context() {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()
            .unwrap();
        let bridge = Arc::new(Bridge::new(
            Url::parse("http://127.0.0.1:1234/").unwrap(),
            runtime.handle().clone(),
            None,
        ));
        // Both the Tauri main thread and launcher EOF observer lack an entered
        // Tokio context. Their admitted close work must use the owned runtime.
        bridge.watch_close(CancellationToken::new());
        bridge.stop.cancel();
        runtime.block_on(bridge.drain());
        assert!(bridge.tasks.is_empty());
    }
    #[test]
    fn exact_origin_and_root_exclude_previews_other_ports_and_credentials() {
        let root = Url::parse("http://127.0.0.1:1234/").unwrap();
        assert!(admits_root(&root, &root.join("#launch=one-use").unwrap()));
        assert!(admits_root(&root, &root.join("/document/").unwrap()));
        assert!(admits_root(
            &root,
            &root.join("/document/view?tab=plugins").unwrap()
        ));
        for url in [
            "http://127.0.0.1:1235/",
            "http://localhost:1234/",
            "http://127.0.0.1:1234/preview-local.html",
            "http://127.0.0.1:1234/preview-online.html",
            "http://127.0.0.1:1234/plugin-sandbox.html",
            "http://127.0.0.1:1234/document/modules/example/vendor/page.html",
            "http://127.0.0.1:1234/api/v2/document",
            "http://user@127.0.0.1:1234/",
            "https://127.0.0.1:1234/",
        ] {
            assert!(!admits_root(&root, &Url::parse(url).unwrap()), "{url}");
        }
    }
    #[test]
    fn sandbox_preview_navigation_never_grants_native_bridge_access() {
        let root = Url::parse("http://127.0.0.1:1234/").unwrap();
        for path in [
            "/preview-local.html",
            "/preview-online.html",
            "/plugin-sandbox.html",
        ] {
            let preview = root.join(path).unwrap();
            assert!(admits_navigation(&root, &preview));
            assert!(!admits_root(&root, &preview));
        }
        let expected = [0x5a_u8; 32];
        let hex_ok = hex::encode(expected);
        assert!(verify_bridge_token(&expected, &hex_ok));
        assert!(!verify_bridge_token(&expected, ""));
        assert!(!verify_bridge_token(&expected, &"5a".repeat(31)));
        assert!(!verify_bridge_token(&expected, &"5b".repeat(32)));
        assert!(!verify_bridge_token(&expected, &"zz".repeat(32)));
        for url in [
            "http://127.0.0.1:1235/preview-local.html",
            "http://user@127.0.0.1:1234/preview-local.html",
            "https://example.invalid/preview-local.html",
        ] {
            assert!(
                !admits_navigation(&root, &Url::parse(url).unwrap()),
                "{url}"
            );
        }
    }
    #[test]
    fn early_close_is_delivered_once_after_the_document_hello() {
        let mut state = CloseState::default();
        let attempt = state.begin().unwrap();
        assert!(!state.ready);
        assert_eq!(state.ready(), (false, Some(attempt.0)));
        assert_eq!(state.ready(), (false, None));
        assert!(!attempt.1.is_cancelled());
        state.acknowledge(attempt.0).unwrap();
        assert!(attempt.1.is_cancelled());
    }
    #[test]
    fn reopen_requests_one_same_origin_cookie_check() {
        let mut state = CloseState {
            recovering: true,
            ..CloseState::default()
        };
        assert_eq!(state.ready(), (true, None));
        assert_eq!(state.ready(), (false, None));
        assert!(!state.recovering);
    }
    #[test]
    fn cancelled_close_does_not_authorize_a_later_attempt() {
        let mut state = CloseState::default();
        let first = state.begin().unwrap();
        assert!(state.begin().is_none());
        state.acknowledge(first.0).unwrap();
        assert!(first.1.is_cancelled());
        let second = state.begin().unwrap();
        assert!(state.acknowledge(first.0).is_err());
        assert!(!second.1.is_cancelled());
    }
    #[test]
    fn project_drag_drop_event_bounds_entries_and_detects_directories() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("note.txt");
        std::fs::write(&file, b"hi").unwrap();
        let ev = DragDropEvent::Drop {
            paths: vec![dir.path().to_path_buf(), file],
            position: tauri::PhysicalPosition::new(12.0, 34.0),
        };
        let projected = project_drag_drop_event(&ev);
        assert_eq!(projected["phase"], "drop");
        let entries = projected["entries"].as_array().unwrap();
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0]["is_directory"], true);
        assert_eq!(entries[1]["is_directory"], false);
        assert_eq!(entries[1]["name"], "note.txt");
    }
}
