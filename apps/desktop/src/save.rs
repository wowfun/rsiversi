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
                let path = match choose(app, &filename, &stop).await {
                    Ok(path) => path,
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
    filename: &str,
    stop: &CancellationToken,
) -> Result<PathBuf, String> {
    let window = app
        .get_webview_window("main")
        .ok_or("Native window is closed")?;
    let (selected, selection) = oneshot::channel();
    app.dialog()
        .file()
        .set_parent(&window)
        .set_title("Export session")
        .set_file_name(filename)
        .save_file(move |path| {
            let _ = selected.send(path);
        });
    // Ordinary cancellation keeps the chooser slot; shutdown must not wait for
    // a callback from a window that is being destroyed.
    await_selection(selection, stop)
        .await?
        .ok_or("Export cancelled")?
        .into_path()
        .map_err(crate::error)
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

#[cfg(test)]
mod tests {
    use super::*;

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
