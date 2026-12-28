//! Offer one authorized copy using the platform's normal drag service.
use crate::native_bridge::Bridge;
use std::path::PathBuf;
use tauri::Webview;
use tokio::sync::{Semaphore, oneshot};

static STAGING: Semaphore = Semaphore::const_new(64 * 1024 * 1024);

async fn stage(
    name: &str,
    response: reqwest::Response,
    stop: &tokio_util::sync::CancellationToken,
) -> Result<(tempfile::TempDir, PathBuf), String> {
    let mut builder = tempfile::Builder::new();
    builder.prefix("rsi-drag-");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        builder.permissions(std::fs::Permissions::from_mode(0o700));
    }
    let dir = builder.tempdir().map_err(crate::error)?;
    let mut file = std::fs::OpenOptions::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        file.mode(0o600);
    }
    let path = dir.path().join(name);
    let handle = file
        .write(true)
        .create_new(true)
        .open(&path)
        .map_err(crate::error)?;
    crate::save::stream(handle, response, stop).await?;
    Ok((dir, path))
}

pub(super) async fn start(
    owner: &Bridge,
    view: &Webview,
    name: &str,
    source: &rsi_desktop_bridge::SessionFile,
) -> Result<serde_json::Value, String> {
    let _active = owner.tasks.token();
    if owner.stop.is_cancelled() {
        return Err("Desktop is closing".into());
    }
    let response = crate::save::source(owner, view, source).await?;
    let length = response.content_length().ok_or("Missing file length")?;
    let charge = u32::try_from(length.max(4096)).map_err(|_| "Native drag staging area is full")?;
    let permit = STAGING
        .try_acquire_many(charge)
        .map_err(|_| "Native drag staging area is full")?;
    let (dir, path) = stage(name, response, &owner.stop).await?;
    let (completed, result) = oneshot::channel();
    offer(view, path, completed)?;
    let delivered = tokio::select! {
        () = owner.stop.cancelled() => false,
        result = result => result.map_err(crate::error)??,
    };
    if delivered {
        // A receiver can open the file after it has accepted the drop.
        let stop = owner.stop.clone();
        owner.tasks.spawn(async move {
            tokio::select! {
                ()=stop.cancelled()=>{},
                ()=tokio::time::sleep(std::time::Duration::from_mins(1))=>{},
            }
            drop(dir);
            drop(permit);
        });
    }
    Ok(serde_json::Value::Bool(delivered))
}

type Completion = oneshot::Sender<Result<bool, String>>;

#[cfg(target_os = "linux")]
fn offer(view: &Webview, path: PathBuf, done: Completion) -> Result<(), String> {
    use gtk::{gdk, prelude::*};
    use std::{cell::Cell, rc::Rc};
    let url = tauri::Url::from_file_path(path).map_err(|()| "Invalid staged file path")?;
    view.with_webview(move |platform| {
        let Some(widget) = platform.inner().toplevel() else {
            return;
        };
        let Some(window) = widget.window() else {
            return;
        };
        let Some(pointer) = window
            .display()
            .default_seat()
            .and_then(|seat| seat.pointer())
        else {
            return;
        };
        let (_, x, y, state) = window.device_position(&pointer);
        if !state.contains(gdk::ModifierType::BUTTON1_MASK) {
            let _ = done.send(Ok(false));
            return;
        }
        let targets = gtk::TargetList::new(&[gtk::TargetEntry::new(
            "text/uri-list",
            gtk::TargetFlags::OTHER_APP,
            0,
        )]);
        let Some(context) =
            widget.drag_begin_with_coordinates(&targets, gdk::DragAction::COPY, 1, None, x, y)
        else {
            let _ = done.send(Err("GTK could not start the drag".into()));
            return;
        };
        let offered = context.clone();
        let supply = widget.connect_drag_data_get(move |_, drag, selection, _, _| {
            if drag == &offered {
                selection.set_uris(&[url.as_str()]);
            }
        });
        // GTK keeps the last negotiated action even when Escape cancels the drop.
        let failed = Rc::new(Cell::new(false));
        let rejected = failed.clone();
        let tracked = context.clone();
        let failure = widget.connect_drag_failed(move |_, drag, _| {
            if drag == &tracked {
                rejected.set(true);
            }
            gtk::glib::Propagation::Proceed
        });
        let handler = Rc::new(Cell::new(None));
        let end = handler.clone();
        let finish = Cell::new(Some((done, supply, failure)));
        handler.set(Some(widget.connect_drag_end(move |source, drag| {
            if drag != &context {
                return;
            }
            let (done, supply, failure) = finish.take().expect("one drag completion");
            source.disconnect(supply);
            source.disconnect(failure);
            source.disconnect(end.take().expect("connected drag end"));
            let _ = done.send(Ok(
                !failed.get() && drag.selected_action().contains(gdk::DragAction::COPY)
            ));
        })));
    })
    .map_err(crate::error)
}

#[cfg(windows)]
fn offer(view: &Webview, path: PathBuf, done: Completion) -> Result<(), String> {
    let window = view.window();
    view.run_on_main_thread(move || {
        let result = window
            .hwnd()
            .map_err(crate::error)
            .and_then(|hwnd| offer_ole(hwnd, &path).map_err(crate::error));
        let _ = done.send(result);
    })
    .map_err(crate::error)
}

#[cfg(windows)]
#[allow(unsafe_code)]
fn offer_ole(
    hwnd: windows::Win32::Foundation::HWND,
    path: &std::path::Path,
) -> windows::core::Result<bool> {
    use windows::{
        Win32::{
            System::{Com::IDataObject, Ole::DROPEFFECT_COPY},
            UI::{
                Input::KeyboardAndMouse::{GetAsyncKeyState, VK_LBUTTON},
                Shell::{BHID_DataObject, IShellItem, SHCreateItemFromParsingName, SHDoDragDrop},
            },
        },
        core::HSTRING,
    };
    // SAFETY: The constant virtual key is a valid Win32 keyboard query.
    if unsafe { GetAsyncKeyState(i32::from(VK_LBUTTON.0)) } >= 0 {
        return Ok(false);
    }
    let name = HSTRING::from(path);
    // SAFETY: Tauri's STA window thread owns the live HWND. The terminated
    // absolute path and its staged file outlive the synchronous Shell call.
    let item: IShellItem = unsafe { SHCreateItemFromParsingName(&name, None)? };
    // SAFETY: BHID_DataObject produces the requested IDataObject interface.
    // Both interfaces remain on their creating apartment until drop.
    let data: IDataObject = unsafe { item.BindToHandler(None, &BHID_DataObject)? };
    // SAFETY: hwnd and data are live throughout the modal OLE drag. The
    // default Shell drop source offers copy only and never owns our file.
    let effect = unsafe { SHDoDragDrop(Some(hwnd), &data, None, DROPEFFECT_COPY)? };
    Ok(effect == DROPEFFECT_COPY)
}

#[cfg(not(any(windows, target_os = "linux")))]
fn offer(_: &Webview, _: PathBuf, _: Completion) -> Result<(), String> {
    Err("File dragging requires Linux or Windows".into())
}

#[tokio::test]
async fn mid_drag_replacement_keeps_the_private_copy_until_release() {
    let original = tempfile::tempdir().unwrap();
    let file = original.path().join("drag.txt");
    std::fs::write(&file, b"test\0data").unwrap();
    let response = reqwest::Response::from(tauri::http::Response::new(reqwest::Body::from(
        std::fs::read(&file).unwrap(),
    )));
    let (dir, path) = stage(
        "drag.txt",
        response,
        &tokio_util::sync::CancellationToken::new(),
    )
    .await
    .unwrap();
    std::fs::remove_file(&file).unwrap();
    std::fs::write(&file, b"replacement").unwrap();
    assert_eq!(path, dir.path().join("drag.txt"));
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
    assert_eq!(std::fs::read(&path).unwrap(), b"test\0data");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        assert_eq!(path.metadata().unwrap().permissions().mode() & 0o077, 0);
        assert_eq!(
            dir.path().metadata().unwrap().permissions().mode() & 0o077,
            0
        );
    }
    drop(dir);
    assert!(!path.exists());
}
