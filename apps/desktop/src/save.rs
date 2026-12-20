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
            rsi_counters::observe!(Locking);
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
        rsi_counters::observe!(Locking);
        self.active.lock().expect("export").take();
        let _ = waiter.send(result);
    }

    pub async fn write(&self, id: &str, event: ExportEvent) -> Result<(), String> {
        let sender = {
            rsi_counters::observe!(Locking);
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
            rsi_counters::observe!(Locking);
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
        rsi_counters::observe!(Locking);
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
            rsi_counters::observe!(Locking);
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

#[derive(Default)]
pub(super) struct SaveAs(Mutex<Option<(String, PathBuf)>>);

impl SaveAs {
    pub async fn pick(
        &self,
        app: &tauri::AppHandle,
        name: &str,
        stop: &CancellationToken,
    ) -> Result<serde_json::Value, String> {
        let Some(path) = choose(app.clone(), "Save As", name, stop).await? else {
            return Ok(serde_json::Value::Null);
        };
        let mut random = [0u8; 32];
        getrandom::fill(&mut random).map_err(crate::error)?;
        let token = hex::encode(random);
        rsi_counters::observe!(Locking);
        *self.0.lock().expect("file selection") = Some((token.clone(), path));
        Ok(serde_json::Value::String(token))
    }

    pub fn take(&self, token: &str) -> Result<PathBuf, String> {
        rsi_counters::observe!(Locking);
        self.0
            .lock()
            .expect("file selection")
            .take_if(|(current, _)| current == token)
            .map(|(_, path)| path)
            .ok_or_else(|| "No matching Save As selection".into())
    }
}

fn stage(directory: &std::path::Path, bytes: &[u8]) -> std::io::Result<tempfile::NamedTempFile> {
    use std::io::Write as _;
    let mut file = tempfile::NamedTempFile::new_in(directory)?;
    file.write_all(bytes)?;
    Ok(file)
}

pub(super) fn replace(path: &std::path::Path, bytes: &[u8]) -> std::io::Result<()> {
    let parent = path.parent().ok_or(std::io::ErrorKind::InvalidInput)?;
    let file = stage(parent, bytes)?;
    file.as_file().sync_data()?;
    file.persist(path)?;
    Ok(())
}

pub(super) fn download(
    directory: &std::path::Path,
    name: &str,
    bytes: &[u8],
) -> std::io::Result<()> {
    use std::path::Path;
    std::fs::create_dir_all(directory)?;
    let mut file = stage(directory, bytes)?;
    let source = Path::new(name);
    let stem = source.file_stem().and_then(|s| s.to_str()).unwrap_or(name);
    let extension = &name[stem.len()..];
    let mut path = directory.join(name);
    let mut n = 1u64;
    loop {
        match file.persist_noclobber(&path) {
            Ok(_) => return Ok(()),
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

    #[test]
    fn downloads_keep_collisions_and_save_as_replaces_only_a_consumed_selection() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("说明.txt");
        std::fs::write(&path, b"original").unwrap();
        download(dir.path(), "说明.txt", b"first").unwrap();
        download(dir.path(), "说明.txt", b"").unwrap();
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
        let selected = SaveAs(Mutex::new(Some(("current".into(), path.clone()))));
        assert!(selected.take("stale").is_err());
        replace(&selected.take("current").unwrap(), b"updated").unwrap();
        assert!(selected.take("current").is_err());
        assert_eq!(std::fs::read(&path).unwrap(), b"updated");
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 3);
    }

    #[cfg(unix)]
    #[test]
    fn download_reserves_a_distinct_name_when_destination_is_a_link() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("target");
        std::fs::write(&target, b"original").unwrap();
        std::os::unix::fs::symlink(&target, dir.path().join(".env")).unwrap();
        download(dir.path(), ".env", b"copy").unwrap();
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
