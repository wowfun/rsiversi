use base64::Engine as _;
use rsi_desktop_bridge::Operation;
use std::io::Write as _;
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, Ordering},
};
use tauri::{AppHandle, DragDropEvent, Manager as _, Url, Webview};
use tauri_plugin_clipboard_manager::ClipboardExt as _;
use tauri_plugin_dialog::DialogExt as _;
use tokio::sync::oneshot;
use tokio_util::{sync::CancellationToken, task::TaskTracker};

const MAX_CLIPBOARD_IMAGE_DIM: u32 = 8192;
const MAX_CLIPBOARD_RGBA_BYTES: usize = 64 * 1024 * 1024;
const MAX_DROPPED_FILES: usize = 64;

pub(super) struct Bridge {
    pub origin: Url,
    token: [u8; 32],
    pub stop: CancellationToken,
    pub finished: CancellationToken,
    pub failed: AtomicBool,
    pub tasks: TaskTracker,
    pub exports: Arc<crate::save::Exports>,
    selection: crate::save::SaveAs,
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
    pub fn new(origin: Url, runtime: tokio::runtime::Handle) -> Self {
        let mut bridge_token = [0_u8; 32];
        getrandom::fill(&mut bridge_token).expect("CSPRNG Desktop bridge token");
        Self {
            origin,
            token: bridge_token,
            stop: CancellationToken::new(),
            finished: CancellationToken::new(),
            failed: AtomicBool::new(false),
            tasks: TaskTracker::new(),
            exports: Arc::new(crate::save::Exports::default()),
            selection: crate::save::SaveAs::default(),
            runtime,
            close: Mutex::default(),
            slots: tokio::sync::Semaphore::new(8),
            directory_picker_busy: AtomicBool::new(false),
        }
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
                    value(payload, file) {{
                        const json = encoder.encode(payload);
                        if (file === undefined) return invoke('rsi_bridge', json, options);
                        const body = new Uint8Array(json.length + file.byteLength);
                        body.set(json);
                        body.set(file, json.length);
                        return invoke('rsi_bridge', body, {{
                            headers: {{ ...options.headers, 'x-rsi-head-bytes': String(json.length) }}
                        }});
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
        rsi_counters::observe!(Locking);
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
        rsi_counters::observe!(Locking);
        self.close.lock().expect("close state").recovering
    }

    pub fn request_close(self: &Arc<Self>, app: &AppHandle) {
        rsi_counters::observe!(Locking);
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
    fn write_file(&self, write: impl FnOnce() -> std::io::Result<()>) -> Result<(), String> {
        let _writing = self.tasks.token();
        if self.stop.is_cancelled() {
            return Err("Desktop is closing".into());
        }
        // The Tauri request owns the file bytes for this call. Borrow them
        // on the multithread runtime without another full-size allocation.
        tokio::task::block_in_place(write).map_err(crate::error)
    }

    pub async fn drain(&self) {
        {
            rsi_counters::observe!(Locking);
            let _close = self.close.lock().expect("close state");
            self.tasks.close();
        }
        self.exports.shutdown().await;
        self.tasks.wait().await;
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
    rsi_counters::observe!(Verification);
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

#[cfg(any(windows, target_os = "linux", test))]
pub(super) fn admits_sidebar_browser_navigation(expected: &Url, actual: &Url) -> bool {
    matches!(actual.scheme(), "http" | "https")
        && actual.username().is_empty()
        && actual.password().is_none()
        && !is_host_endpoint(expected, actual)
}

#[cfg(any(windows, target_os = "linux", test))]
pub(super) fn is_host_endpoint(expected: &Url, actual: &Url) -> bool {
    if expected.port_or_known_default() != actual.port_or_known_default() {
        return false;
    }
    let host = actual.host_str().unwrap_or_default().trim_end_matches('.');
    host == expected.host_str().unwrap_or_default()
        || matches!(
            host,
            "localhost" | "127.0.0.1" | "[::1]" | "[::ffff:7f00:1]"
        )
        || host.ends_with(".localhost")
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
    let head = request
        .headers()
        .get("x-rsi-head-bytes")
        .map(|value| {
            value
                .to_str()
                .ok()
                .and_then(|v| v.parse().ok())
                .ok_or("Invalid Desktop attachment")
        })
        .transpose()?;
    let (operation, file) = rsi_desktop_bridge::decode(payload, head).map_err(str::to_owned)?;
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
            rsi_counters::observe!(Locking);
            let (reopen, attempt) = owner.close.lock().expect("close state").ready();
            if let Some(attempt) = attempt {
                owner.deliver_close(app, attempt);
            }
            return Ok(serde_json::json!({"reopen": reopen}));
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
        Operation::FileSave {
            name,
            mode: rsi_desktop_bridge::FileSaveMode::SaveAs,
        } => {
            return owner.selection.pick(app, &name, &owner.stop).await;
        }
        Operation::FileSave {
            name,
            mode: rsi_desktop_bridge::FileSaveMode::Download,
        } => {
            let directory = app.path().download_dir();
            #[cfg(target_os = "linux")]
            let directory =
                directory.or_else(|_| app.path().home_dir().map(|home| home.join("Downloads")));
            let directory = directory.map_err(crate::error)?;
            owner.write_file(|| {
                crate::save::download(&directory, &name, file.expect("download bytes"))
            })?;
        }
        Operation::FileSaveFinish { token } => {
            let path = owner.selection.take(&token)?;
            if let Some(file) = file {
                owner.write_file(|| crate::save::replace(&path, file))?;
            }
        }
        Operation::FileDragOut { name } => {
            return crate::drag_out::start(&owner, &webview, &name, file.expect("drag bytes"))
                .await;
        }
        Operation::DeviceInfo {} => {
            return Ok(serde_json::Value::String(crate::device_info::read()));
        }
        Operation::RequestClose {} => owner.request_close(app),
        Operation::CloseWindow {} => webview.window().close().map_err(crate::error)?,
        Operation::Minimize {} => webview.window().minimize().map_err(crate::error)?,
        Operation::SetTray { enabled, locale } => crate::tray::set(app, enabled, locale).await?,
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
        Operation::Clipboard { text } => app.clipboard().write_text(text).map_err(crate::error)?,
        Operation::ExportOpen { event } => return owner.exports.open(app.clone(), event).await,
        Operation::ExportWrite { token, event } => owner.exports.write(&token, event).await?,
        Operation::ExportFinish { token } => return owner.exports.finish(&token).await,
        Operation::ExportCancel { token } => owner.exports.cancel(&token),
        Operation::Close { attempt, ready } => {
            rsi_counters::observe!(Locking);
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
            // Clipboard::read_image must never execute on the GTK main thread.
            let app_handle = app.clone();
            let result =
                tokio::task::spawn_blocking(move || -> Result<serde_json::Value, String> {
                    let Ok(image) = app_handle.clipboard().read_image() else {
                        return Ok(serde_json::Value::Null);
                    };
                    let width = image.width();
                    let height = image.height();
                    let png = encode_rgba_png(width, height, image.rgba())?;
                    rsi_counters::observe!(Budgets);
                    if png.len() > rsi_desktop_bridge::MAX_CLIPBOARD {
                        return Err("Clipboard image exceeds 16 MiB".into());
                    }
                    rsi_counters::observe!(Encoding);
                    let encoded = base64::engine::general_purpose::STANDARD.encode(&png);
                    Ok(serde_json::json!({
                        "media_type": "image/png",
                        "base64": encoded,
                        "width": width,
                        "height": height,
                    }))
                })
                .await
                .map_err(|_| "Native clipboard image task failed".to_owned())??;
            return Ok(result);
        }
        #[cfg(any(windows, target_os = "linux"))]
        Operation::Menu { menu, x, y, locale } => {
            let choice = crate::menu::show(&webview, menu, x, y, locale).await?;
            match choice {
                Some("quit") => owner.request_close(app),
                Some("paste") => {
                    let text = app.clipboard().read_text().map_err(crate::error)?;
                    if text.len() > rsi_desktop_bridge::MAX_CLIPBOARD {
                        return Err("Clipboard text exceeds 16 MiB".into());
                    }
                    return Ok(serde_json::json!({"paste":text}));
                }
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

fn project_drag_drop_event(event: &DragDropEvent) -> serde_json::Value {
    let collect_entries = |paths: &[std::path::PathBuf]| -> Vec<serde_json::Value> {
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
    };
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

fn crc32_ieee(chunks: &[&[u8]]) -> u32 {
    let mut crc = 0xFFFF_FFFF_u32;
    for slice in chunks {
        for &byte in *slice {
            crc ^= u32::from(byte);
            for _ in 0..8 {
                let mask = 0_u32.wrapping_sub(crc & 1);
                crc = (crc >> 1) ^ (0xEDB8_8320_u32 & mask);
            }
        }
    }
    !crc
}

fn push_png_chunk(out: &mut Vec<u8>, kind: [u8; 4], data: &[u8]) -> Result<(), String> {
    let len = u32::try_from(data.len()).map_err(|_| "PNG chunk exceeds u32 bound".to_owned())?;
    out.extend_from_slice(&len.to_be_bytes());
    out.extend_from_slice(&kind);
    out.extend_from_slice(data);
    let crc = crc32_ieee(&[&kind, data]);
    out.extend_from_slice(&crc.to_be_bytes());
    Ok(())
}

pub(super) fn encode_rgba_png(width: u32, height: u32, rgba: &[u8]) -> Result<Vec<u8>, String> {
    if width == 0
        || height == 0
        || rsi_counters::observe!(Budgets, width > MAX_CLIPBOARD_IMAGE_DIM)
        || rsi_counters::observe!(Budgets, height > MAX_CLIPBOARD_IMAGE_DIM)
    {
        return Err("Clipboard image dimensions exceed bounds".into());
    }
    let expected = (width as usize)
        .checked_mul(height as usize)
        .and_then(|pixels| pixels.checked_mul(4))
        .ok_or_else(|| "Clipboard image size overflow".to_owned())?;
    if rsi_counters::observe!(Budgets, expected > MAX_CLIPBOARD_RGBA_BYTES)
        || rgba.len() != expected
    {
        return Err("Clipboard image buffer exceeds bounds or mismatches dimensions".into());
    }
    let row_bytes = (width as usize) * 4;
    let mut encoder = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::fast());
    for row in rgba.chunks_exact(row_bytes) {
        encoder.write_all(&[0_u8]).map_err(crate::error)?;
        encoder.write_all(row).map_err(crate::error)?;
    }
    let compressed = encoder.finish().map_err(crate::error)?;
    let mut png = Vec::with_capacity(8 + 25 + 12 + compressed.len() + 12);
    png.extend_from_slice(b"\x89PNG\r\n\x1a\n");
    let mut ihdr = [0_u8; 13];
    ihdr[0..4].copy_from_slice(&width.to_be_bytes());
    ihdr[4..8].copy_from_slice(&height.to_be_bytes());
    ihdr[8] = 8; // 8-bit depth
    ihdr[9] = 6; // RGBA
    ihdr[10] = 0; // Deflate
    ihdr[11] = 0; // Standard filter
    ihdr[12] = 0; // No interlace
    push_png_chunk(&mut png, *b"IHDR", &ihdr)?;
    push_png_chunk(&mut png, *b"IDAT", &compressed)?;
    push_png_chunk(&mut png, *b"IEND", &[])?;
    Ok(png)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn close_observer_can_start_outside_a_tokio_runtime_context() {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()
            .unwrap();
        let bridge = Arc::new(Bridge::new(
            Url::parse("http://127.0.0.1:1234/").unwrap(),
            runtime.handle().clone(),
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
    fn sidebar_browser_child_navigation_admits_only_non_app_http_and_https_without_credentials() {
        let root = Url::parse("http://127.0.0.1:1234/").unwrap();
        for url in [
            "http://127.0.0.1:5173/",
            "http://localhost:8080/docs",
            "https://example.com/path?q=1",
        ] {
            assert!(
                admits_sidebar_browser_navigation(&root, &Url::parse(url).unwrap()),
                "expected allowed: {url}"
            );
        }
        for url in [
            "http://127.0.0.1:1234/",
            "http://127.0.0.1:1234/document/",
            "http://127.1:1234/",
            "https://LOCALHOST.:1234/",
            "http://foo.localhost:1234/",
            "http://[::1]:1234/",
            "about:blank",
            "https://user:pass@example.com/",
            "http://user@127.0.0.1:5173/",
            "file:///etc/passwd",
            "data:text/html,<h1>x</h1>",
            "javascript:alert(1)",
        ] {
            assert!(
                !admits_sidebar_browser_navigation(&root, &Url::parse(url).unwrap()),
                "expected rejected: {url}"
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
    fn encode_rgba_png_emits_valid_signature_chunks_and_bounds() {
        let rgba = [
            255, 0, 0, 255, 0, 255, 0, 255, // row 0
            0, 0, 255, 255, 255, 255, 255, 255, // row 1
        ];
        let png = encode_rgba_png(2, 2, &rgba).unwrap();
        assert_eq!(&png[0..8], b"\x89PNG\r\n\x1a\n");
        assert_eq!(&png[12..16], b"IHDR");
        assert_eq!(u32::from_be_bytes(png[16..20].try_into().unwrap()), 2);
        assert_eq!(u32::from_be_bytes(png[20..24].try_into().unwrap()), 2);
        assert_eq!(&png[png.len() - 8..png.len() - 4], b"IEND");
        // Reject zero/oversized/mismatched dimensions.
        assert!(encode_rgba_png(0, 2, &[]).is_err());
        assert!(encode_rgba_png(2, 2, &rgba[..12]).is_err());
        assert!(encode_rgba_png(MAX_CLIPBOARD_IMAGE_DIM + 1, 1, &[]).is_err());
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
