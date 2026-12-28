use rsi_session_protocol::export::{ExportEvent, ExportStream, ExportVerifier};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use tauri::Manager as _;
use tauri_plugin_dialog::DialogExt as _;
use tokio::sync::{mpsc, oneshot};
use tokio_util::{sync::CancellationToken, task::TaskTracker};

type Completion = oneshot::Receiver<Result<serde_json::Value, String>>;
type Input = Option<(ExportEvent, oneshot::Sender<()>)>;
struct Active {
    id: String,
    stop: CancellationToken,
    sender: mpsc::Sender<Input>,
    completion: Option<Completion>,
}
#[derive(Default)]
pub(super) struct Exports {
    active: Mutex<Option<Active>>,
    tasks: TaskTracker,
    stopped: CancellationToken,
}
impl Exports {
    pub async fn open(
        self: &Arc<Self>,
        app: tauri::AppHandle,
        first: ExportEvent,
    ) -> Result<serde_json::Value, String> {
        let mut verifier = ExportVerifier::default();
        verifier.accept(&first, None).map_err(crate::error)?;
        let ExportEvent::Start { filename, .. } = &first else {
            return Err("Export must start with metadata".into());
        };
        let filename = filename.clone();
        let mut random = [0; 32];
        getrandom::fill(&mut random).map_err(crate::error)?;
        let id = hex::encode(random);
        let stop = self.stopped.child_token();
        let (sender, receiver) = mpsc::channel(1);
        let (completed, completion) = oneshot::channel();
        let (opened, opening) = oneshot::channel();
        {
            let mut active = self.active.lock().expect("export");
            if self.stopped.is_cancelled() || active.is_some() {
                return Err("A native export is active or closing".into());
            }
            *active = Some(Active {
                id: id.clone(),
                stop: stop.clone(),
                sender,
                completion: Some(completion),
            });
            let owner = self.clone();
            self.tasks.spawn(async move {
                let path = match choose(app, "Export session", &filename, &stop).await {
                    Ok(Some(path)) => path,
                    Ok(None) => return owner.settle(opened, Err("Export cancelled".into())),
                    Err(error) => return owner.settle(opened, Err(error)),
                };
                let result = if opened.send(Ok(())).is_ok() {
                    save(path, first, filename, receiver, stop).await
                } else {
                    Err("Export document disappeared".into())
                };
                owner.settle(completed, result);
            });
        }
        opening.await.map_err(|_| "Native export did not open")??;
        Ok(serde_json::json!({ "token": id }))
    }

    fn settle<T>(&self, waiter: oneshot::Sender<T>, result: T) {
        // Only the task that reserved the slot releases it. A woken caller may open again.
        self.active.lock().expect("export").take();
        let _ = waiter.send(result);
    }

    pub async fn write(&self, id: &str, event: ExportEvent) -> Result<(), String> {
        let sender = {
            let active = self.active.lock().expect("export");
            let active = active
                .as_ref()
                .filter(|value| value.id == id && value.completion.is_some())
                .ok_or("Native export is unavailable")?;
            active.sender.clone()
        };
        // Bounded nonqueued admission also rejects concurrent document writers.
        let (accepted, acknowledgment) = oneshot::channel();
        sender
            .try_send(Some((event, accepted)))
            .map_err(|_| "Native export is busy or closed")?;
        acknowledgment
            .await
            .map_err(|_| "Native export rejected the event".into())
    }
    pub async fn finish(&self, id: &str) -> Result<serde_json::Value, String> {
        let (sender, completion) = {
            let mut active = self.active.lock().expect("export");
            let active = active
                .as_mut()
                .filter(|value| value.id == id)
                .ok_or("Native export is unavailable")?;
            (
                active.sender.clone(),
                active
                    .completion
                    .take()
                    .ok_or("Native export is already finishing")?,
            )
        };
        sender
            .send(None)
            .await
            .map_err(|_| "Native export failed before completion")?;
        completion
            .await
            .map_err(|_| "Native persistence result unavailable")?
    }
    pub fn cancel(&self, id: &str) {
        if let Some(active) = self
            .active
            .lock()
            .expect("export")
            .as_ref()
            .filter(|value| value.id == id)
        {
            active.stop.cancel();
        }
    }
    pub async fn shutdown(&self) {
        {
            let _active = self.active.lock().expect("export");
            self.stopped.cancel();
            self.tasks.close();
        }
        self.tasks.wait().await;
    }
}

async fn choose(
    app: tauri::AppHandle,
    title: &str,
    filename: &str,
    stop: &CancellationToken,
) -> Result<Option<PathBuf>, String> {
    let window = app
        .get_webview_window("main")
        .ok_or("Native window is closed")?;
    let (selected, selection) = oneshot::channel();
    app.dialog()
        .file()
        .set_parent(&window)
        .set_title(title)
        .set_file_name(filename)
        .save_file(move |path| {
            let _ = selected.send(path);
        });
    // Ordinary cancellation keeps the chooser slot; shutdown must not wait for
    // a callback from a window that is being destroyed.
    await_selection(selection, stop)
        .await?
        .map(|value| value.into_path().map_err(crate::error))
        .transpose()
}

async fn save(
    path: PathBuf,
    first: ExportEvent,
    filename: String,
    mut receiver: mpsc::Receiver<Input>,
    stop: CancellationToken,
) -> Result<serde_json::Value, String> {
    let stream: ExportStream = Box::pin(async_stream::try_stream! {
        yield first;
        loop {
            // A vanished document cannot leave a temporary file and reservation forever.
            let event = tokio::time::timeout(std::time::Duration::from_secs(30), receiver.recv())
                .await.map_err(|_| rsi_session_protocol::SessionError::Invalid("Native export input timed out".into()))?
                .ok_or_else(|| rsi_session_protocol::SessionError::Invalid("Native export input closed".into()))?;
            let Some((event, accepted)) = event else { break; };
            yield event;
            let _ = accepted.send(());
        }
    });
    let bytes = rsi_session_export::write_file(stream, &path, stop)
        .await
        .map_err(crate::error)?;
    Ok(serde_json::json!({"filename":filename,"bytes":bytes.to_string()}))
}

async fn await_selection<T>(
    selection: oneshot::Receiver<T>,
    shutdown: &CancellationToken,
) -> Result<T, String> {
    tokio::select! { biased;
        () = shutdown.cancelled() => Err("Export cancelled during shutdown".into()),
        path = selection => path.map_err(|_| "Native save dialog closed".into()),
    }
}

pub(super) async fn source(
    owner: &crate::native_bridge::Bridge,
    view: &tauri::Webview,
    source: &rsi_desktop_bridge::SessionFile,
) -> Result<reqwest::Response, String> {
    static CLIENT: std::sync::LazyLock<Result<reqwest::Client, reqwest::Error>> =
        std::sync::LazyLock::new(|| {
            reqwest::Client::builder()
                .no_proxy()
                .redirect(reqwest::redirect::Policy::none())
                .read_timeout(std::time::Duration::from_mins(1))
                .build()
        });
    let client = CLIENT.as_ref().map_err(crate::error)?;
    let mut url = owner
        .origin
        .join("/api/v2/session-file")
        .map_err(crate::error)?;
    let cookie_name = rsi_api_http::browser_cookie_name(url.authority());
    // Tauri's cookie API is synchronous and can block on the UI thread.
    let cookies =
        tokio::task::block_in_place(|| view.cookies_for_url(url.clone())).map_err(crate::error)?;
    let cookie = cookies
        .into_iter()
        .find(|cookie| cookie.name() == cookie_name)
        .ok_or("The main window is no longer connected")?;
    let file = serde_json::json!({
        "target": source.target,
        "input": {"location": source.location, "path": source.path}
    });
    url.query_pairs_mut()
        .append_pair("device", source.device.as_str())
        .append_pair("file", &file.to_string());
    let request = client
        .get(url)
        .header("Origin", owner.origin.origin().ascii_serialization())
        .header("Sec-Fetch-Site", "same-origin")
        .header("Cookie", format!("{cookie_name}={}", cookie.value()));
    let response = tokio::select! {
        biased;
        () = owner.stop.cancelled() => return Err("Desktop is closing".into()),
        response = request.send() => response.map_err(|error| crate::error(error.without_url()))?,
    };
    if response.status() != reqwest::StatusCode::OK {
        return Err(format!("Session file unavailable ({})", response.status()));
    }
    Ok(response)
}

pub(super) async fn stream(
    handle: std::fs::File,
    mut response: reqwest::Response,
    stop: &CancellationToken,
) -> Result<std::fs::File, String> {
    use tokio::io::AsyncWriteExt as _;
    let mut writer = tokio::fs::File::from_std(handle);
    // The HTTP driver rejects an incomplete Content-Length before EOF.
    loop {
        let chunk = tokio::select! {
            biased;
            () = stop.cancelled() => return Err("Desktop is closing".into()),
            chunk = response.chunk() => chunk.map_err(|error| crate::error(error.without_url()))?,
        };
        let Some(chunk) = chunk else {
            break;
        };
        writer.write_all(&chunk).await.map_err(crate::error)?;
    }
    writer.flush().await.map_err(crate::error)?;
    Ok(writer.into_std().await)
}

pub(super) async fn save_file(
    owner: &crate::native_bridge::Bridge,
    view: &tauri::Webview,
    name: &str,
    mode: rsi_desktop_bridge::FileSaveMode,
    file: &rsi_desktop_bridge::SessionFile,
) -> Result<serde_json::Value, String> {
    use rsi_desktop_bridge::FileSaveMode;
    let _active = owner.tasks.token();
    let app = view.app_handle();
    let destination = match mode {
        FileSaveMode::SaveAs => choose(app.clone(), "Save As", name, &owner.stop).await?,
        FileSaveMode::Download => {
            let directory = app.path().download_dir();
            #[cfg(target_os = "linux")]
            let directory =
                directory.or_else(|_| app.path().home_dir().map(|home| home.join("Downloads")));
            Some(directory.map_err(crate::error)?.join(name))
        }
    };
    publish(destination, mode, source(owner, view, file), &owner.stop).await
}

async fn publish(
    destination: Option<PathBuf>,
    mode: rsi_desktop_bridge::FileSaveMode,
    source: impl Future<Output = Result<reqwest::Response, String>>,
    stop: &CancellationToken,
) -> Result<serde_json::Value, String> {
    use rsi_desktop_bridge::FileSaveMode;
    let Some(path) = destination else {
        return Ok(serde_json::json!({"status":"cancelled","path":null}));
    };
    let directory = path
        .parent()
        .ok_or("A save destination requires a directory")?;
    let name = path
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or("Invalid destination name")?;
    if matches!(mode, FileSaveMode::Download) {
        tokio::fs::create_dir_all(directory)
            .await
            .map_err(crate::error)?;
    }
    let response = source.await?;
    let (handle, temp_path) = tempfile::NamedTempFile::new_in(directory)
        .map_err(crate::error)?
        .into_parts();
    let file =
        tempfile::NamedTempFile::from_parts(stream(handle, response, stop).await?, temp_path);
    let path = match mode {
        FileSaveMode::SaveAs => tokio::task::spawn_blocking(move || {
            file.as_file().sync_data()?;
            file.persist(&path)?;
            Ok::<_, std::io::Error>(path)
        })
        .await
        .map_err(crate::error)?
        .map_err(crate::error)?,
        FileSaveMode::Download => download(directory, name, file).map_err(crate::error)?,
    };
    Ok(serde_json::json!({"status":"saved","path":path.to_string_lossy()}))
}

fn download(
    directory: &std::path::Path,
    name: &str,
    mut file: tempfile::NamedTempFile,
) -> std::io::Result<PathBuf> {
    use std::path::Path;
    let source = Path::new(name);
    let stem = source.file_stem().and_then(|s| s.to_str()).unwrap_or(name);
    let extension = &name[stem.len()..];
    let mut path = directory.join(name);
    let mut n = 1u64;
    loop {
        match file.persist_noclobber(&path) {
            Ok(_) => return Ok(path),
            Err(error) if error.error.kind() == std::io::ErrorKind::AlreadyExists => {
                file = error.file;
                path.set_file_name(format!("{stem} ({n}){extension}"));
                n += 1;
            }
            Err(error) => return Err(error.error),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use rsi_desktop_bridge::FileSaveMode;
    use std::future::ready;

    fn contents(bytes: &'static [u8]) -> impl Future<Output = Result<reqwest::Response, String>> {
        ready(Ok(reqwest::Response::from(tauri::http::Response::new(
            reqwest::Body::from(bytes),
        ))))
    }

    #[tokio::test]
    async fn truncated_http_stream_cannot_replace_a_chosen_destination() {
        use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!(
            "http://{}/api/v2/session-file",
            listener.local_addr().unwrap()
        );
        let server = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut request = [0; 1024];
            assert!(socket.read(&mut request).await.unwrap() > 0);
            socket
                .write_all(
                    b"HTTP/1.1 200 OK\r\nContent-Length: 1000\r\nConnection: close\r\n\r\npartial",
                )
                .await
                .unwrap();
        });
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("export.txt");
        std::fs::write(&path, b"untouched").unwrap();
        let request = reqwest::Client::builder()
            .no_proxy()
            .build()
            .unwrap()
            .get(url);
        let response = request.send().await.unwrap();
        assert!(
            publish(
                Some(path.clone()),
                FileSaveMode::SaveAs,
                ready(Ok(response)),
                &CancellationToken::new()
            )
            .await
            .is_err()
        );
        server.await.unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"untouched");
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
    }

    #[tokio::test]
    async fn cancelled_save_as_does_not_open_the_source() {
        let result = publish(
            None,
            FileSaveMode::SaveAs,
            async { panic!("cancelled chooser read the file") },
            &CancellationToken::new(),
        )
        .await
        .unwrap();
        assert_eq!(
            result,
            serde_json::json!({"status":"cancelled","path":null})
        );
    }

    #[tokio::test]
    async fn downloads_keep_collisions_and_save_as_replaces_only_the_chosen_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("说明.txt");
        let stop = CancellationToken::new();
        std::fs::write(&path, b"original").unwrap();
        let first = publish(
            Some(path.clone()),
            FileSaveMode::Download,
            contents(b"first"),
            &stop,
        )
        .await
        .unwrap();
        assert_eq!(
            first,
            serde_json::json!({"status":"saved","path":dir.path().join("说明 (1).txt")})
        );
        publish(
            Some(path.clone()),
            FileSaveMode::Download,
            contents(b""),
            &stop,
        )
        .await
        .unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"original");
        assert_eq!(
            std::fs::read(dir.path().join("说明 (1).txt")).unwrap(),
            b"first"
        );
        assert_eq!(
            std::fs::metadata(dir.path().join("说明 (2).txt"))
                .unwrap()
                .len(),
            0
        );
        let cancelled = CancellationToken::new();
        cancelled.cancel();
        assert!(
            publish(
                Some(path.clone()),
                FileSaveMode::SaveAs,
                contents(b"cancelled"),
                &cancelled
            )
            .await
            .is_err()
        );
        assert_eq!(std::fs::read(&path).unwrap(), b"original");
        publish(
            Some(path.clone()),
            FileSaveMode::SaveAs,
            contents(b"updated"),
            &stop,
        )
        .await
        .unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"updated");
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 3);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn download_reserves_a_distinct_name_when_destination_is_a_link() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("target");
        std::fs::write(&target, b"original").unwrap();
        std::os::unix::fs::symlink(&target, dir.path().join(".env")).unwrap();
        publish(
            Some(dir.path().join(".env")),
            FileSaveMode::Download,
            contents(b"copy"),
            &CancellationToken::new(),
        )
        .await
        .unwrap();
        assert_eq!(std::fs::read(target).unwrap(), b"original");
        assert_eq!(std::fs::read(dir.path().join(".env (1)")).unwrap(), b"copy");
    }

    #[tokio::test]
    async fn completion_retires_the_writer_even_if_its_document_has_gone() {
        let exports = Exports::default();
        for disconnected in [false, true] {
            let (sender, mut input) = mpsc::channel(1);
            let (completed, completion) = oneshot::channel();
            *exports.active.lock().unwrap() = Some(Active {
                id: "save".into(),
                stop: CancellationToken::new(),
                sender,
                completion: Some(completion),
            });
            let mut finish = Box::pin(exports.finish("save"));
            tokio::select! {
                result = &mut finish => panic!("finish returned before the sink: {result:?}"),
                event = input.recv() => assert!(matches!(event, Some(None))),
            }
            if disconnected {
                drop(finish);
                exports.settle(completed, Err("cancelled".into()));
            } else {
                exports.settle(completed, Ok(serde_json::Value::Null));
                finish.await.unwrap();
            }
            assert!(exports.active.lock().unwrap().is_none());
        }
    }

    #[tokio::test]
    async fn shutdown_releases_pending_chooser_and_rejects_late_selection() {
        let shutdown = CancellationToken::new();
        let (sender, receiver) = oneshot::channel::<String>();
        shutdown.cancel();
        assert!(await_selection(receiver, &shutdown).await.is_err());
        assert!(sender.send("late path".into()).is_err());
    }

    #[tokio::test]
    async fn active_chooser_delivers_selection_but_shutdown_wins_a_ready_callback() {
        let shutdown = CancellationToken::new();
        let (sender, receiver) = oneshot::channel();
        sender.send("selected").unwrap();
        assert_eq!(
            await_selection(receiver, &shutdown).await.unwrap(),
            "selected"
        );
        let (sender, receiver) = oneshot::channel();
        sender.send("late selection").unwrap();
        shutdown.cancel();
        assert!(await_selection(receiver, &shutdown).await.is_err());
    }
}
