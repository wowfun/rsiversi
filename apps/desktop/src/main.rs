mod data;
mod device_info;
mod drag_out;
#[cfg(any(target_os = "linux", windows))]
mod menu;
mod native_bridge;
mod options;
#[cfg(any(target_os = "linux", windows))]
mod recovery;
mod save;
mod tray;
#[cfg(target_os = "linux")]
mod webkit;
#[cfg(any(target_os = "linux", windows))]
mod webview_browser;

use native_bridge::Bridge;
use std::{
    sync::{Arc, atomic::Ordering},
    time::Duration,
};
use tauri::Manager as _;
use tokio::io::AsyncReadExt as _;

fn error(value: impl std::fmt::Display) -> String {
    value.to_string()
}
fn main() {
    #[cfg(target_os = "linux")]
    {
        // SAFETY: `main` is single-threaded here before any Tokio worker, GTK thread,
        // or child process exists, so setting process environment defaults cannot race
        // with concurrent `getenv` readers.
        #[allow(unsafe_code)]
        unsafe {
            if std::env::var_os("WEBKIT_DISABLE_COMPOSITING_MODE").is_none() {
                std::env::set_var("WEBKIT_DISABLE_COMPOSITING_MODE", "1");
            }
            if std::env::var_os("WEBKIT_DISABLE_DMABUF_RENDERER").is_none() {
                std::env::set_var("WEBKIT_DISABLE_DMABUF_RENDERER", "1");
            }
        }
    }
    let code = match run() {
        Ok(code) => code,
        Err(error) => {
            eprintln!("error: {error}");
            2
        }
    };
    std::process::exit(code);
}
fn run() -> Result<i32, String> {
    let Some(options) = options::parse(std::env::args_os().skip(1))? else {
        println!("{}", options::HELP);
        return Ok(0);
    };
    #[cfg(windows)]
    options::require_webview(tauri::webview_version())?;
    let package = options.pin_package()?;
    let managed = options.managed();
    let mut runtime_builder = tokio::runtime::Builder::new_multi_thread();
    let workers = std::thread::available_parallelism().map_or(1, |count| count.get().min(2));
    runtime_builder
        .worker_threads(workers)
        .thread_stack_size(512 * 1024)
        .max_blocking_threads(4);
    let runtime = runtime_builder.enable_all().build().map_err(error)?;
    tauri::async_runtime::set(runtime.handle().clone());
    let (launched, data) = std::thread::scope(|scope| {
        let state_dir = options.paths.state();
        let data_handle = scope.spawn(move || data::prepare(state_dir));
        let launched = prepare_launch(&options, &runtime);
        let data = data_handle
            .join()
            .map_err(|_| "Desktop state preparation worker failed".to_owned())?;
        Ok::<_, String>((launched?, data?))
    })?;
    let Some((stream, launch)) = launched else {
        return Ok(0);
    };
    let mut root = launch.clone();
    root.set_fragment(None);
    let owner = Arc::new(Bridge::new(root.clone(), runtime.handle().clone(), package));
    let app = create_window(root, launch, data, owner.clone())?;
    #[cfg(target_os = "linux")]
    webkit::schedule_post_startup_memory_trim();
    let cleanup = runtime.spawn(supervise(owner.clone(), app.handle().clone(), stream));
    let parent_thread = managed
        .then(|| {
            let managed_owner = owner.clone();
            let managed_app = app.handle().clone();
            std::thread::Builder::new()
                .name("launcher-control".into())
                .spawn(move || {
                    use std::io::Read as _;
                    let mut byte = [0];
                    let _ = std::io::stdin().read(&mut byte);
                    managed_owner.request_close(&managed_app);
                })
        })
        .transpose()
        .map_err(error)?;
    let events = owner.clone();
    let mut fullscreen = false;
    let exit = app.run_return(move |app, event| match event {
        tauri::RunEvent::WindowEvent {
            label,
            event: tauri::WindowEvent::Resized(_),
            ..
        } if label == "main" => {
            if let Some(window) = app.get_webview_window("main")
                && let Ok(now) = window.is_fullscreen()
                && now != fullscreen
            {
                fullscreen = now;
                let _ = window.eval(format!(
                    "document.documentElement.toggleAttribute('data-fullscreen',{now})"
                ));
            }
        }
        tauri::RunEvent::WindowEvent {
            label,
            event: tauri::WindowEvent::CloseRequested { api, .. },
            ..
        } if label == "main" && !events.finished.is_cancelled() => {
            api.prevent_close();
            tray::close_window(app, &events);
        }
        tauri::RunEvent::ExitRequested { api, .. } if !events.finished.is_cancelled() => {
            api.prevent_exit();
            events.request_close(app);
        }
        tauri::RunEvent::WindowEvent {
            label,
            event: tauri::WindowEvent::DragDrop(drag_event),
            ..
        } if label == "main" && !events.finished.is_cancelled() => {
            native_bridge::dispatch_file_drop(&events, app, &drag_event);
        }
        tauri::RunEvent::WindowEvent {
            label,
            event: tauri::WindowEvent::Destroyed,
            ..
        } if label == "main" => events.stop.cancel(),
        _ => {}
    });
    owner.stop.cancel();
    runtime.block_on(cleanup).map_err(error)?;
    // Standard input has no portable cancellable read. This observer owns no
    // mutation or Tokio blocking task; process exit closes its pipe after all
    // admitted native persistence and listener cleanup has settled.
    if let Some(thread) = parent_thread
        && thread.is_finished()
    {
        thread.join().map_err(|_| "Launcher observer failed")?;
    }
    let status = exit.max(i32::from(owner.failed.load(Ordering::Acquire)));
    eprintln!("desktop: cleanup completed with status {status}");
    Ok(status)
}

type Listener = Box<dyn rsi_service_host::LocalStream>;

async fn supervise(owner: Arc<Bridge>, app: tauri::AppHandle, listener: Option<Listener>) {
    let disconnected = async {
        if let Some(mut stream) = listener {
            tokio::select! { biased;
                () = owner.stop.cancelled() => {},
                () = watch_listener(&mut stream, || show_main(&app)) => {
                    eprintln!("desktop: Host listener connection closed");
                    owner.failed.store(true, Ordering::Release);
                    owner.request_close(&app);
                }
            }
        }
    };
    let interrupted = async {
        tokio::select! { biased;
            () = owner.stop.cancelled() => {},
            result = tokio::signal::ctrl_c() => if result.is_ok() { owner.request_close(&app); },
        }
    };
    tokio::join!(disconnected, interrupted, owner.stop.cancelled());
    owner.drain().await;
    owner.finished.cancel();
    app.exit(i32::from(owner.failed.load(Ordering::Acquire)));
}

fn prepare_launch(
    options: &options::Options,
    runtime: &tokio::runtime::Runtime,
) -> Result<Option<(Option<Listener>, tauri::Url)>, String> {
    if options.frontend {
        let (sender, receiver) = std::sync::mpsc::sync_channel(1);
        let input = std::thread::spawn(move || {
            let _ = sender.send(rsi_web_control::DesktopLaunch::read(
                &mut std::io::stdin().lock(),
            ));
        });
        let launch = receiver
            .recv_timeout(Duration::from_secs(30))
            .map_err(|_| "Desktop launch handoff deadline elapsed")?
            .map_err(error)?;
        input
            .join()
            .map_err(|_| "Desktop launch input worker failed")?;
        rsi_desktop_bridge::admit_frontend(Some(&launch.desktop_bridge))?;
        return Ok(Some((None, tauri::Url::parse(&launch.url).map_err(error)?)));
    }
    runtime.block_on(async {
        let paths =
            rsi_service_host::ServiceHostPaths::from_host_paths(&options.paths).map_err(error)?;
        let owner = paths
            .read_metadata()
            .map_err(error)?
            .ok_or("No active Host; start Desktop through rsi desktop")?;
        let mut stream = rsi_service_host::connect_local_service(&owner, "web")
            .await
            .map_err(error)?;
        rsi_web_control::encode_frame(
            &mut stream,
            &rsi_web_control::Request {
                epoch: owner.host_epoch.clone(),
                protocol: rsi_web_control::protocol_descriptor(),
                command: rsi_web_control::Command::Desktop {
                    assets: options.assets.clone(),
                    desktop_bridge: rsi_desktop_bridge::protocol_descriptor(),
                },
            },
        )
        .await
        .map_err(error)?;
        let reply = tokio::time::timeout(
            Duration::from_secs(30),
            rsi_web_control::decode_frame::<rsi_web_control::Reply>(&mut stream),
        )
        .await
        .map_err(error)?
        .map_err(error)?;
        match reply {
            rsi_web_control::Reply::Ready {
                address,
                ticket: Some(ticket),
                desktop_bridge,
            } if address.ip().is_loopback() => {
                rsi_desktop_bridge::admit_frontend(desktop_bridge.as_ref())?;
                Ok(Some((
                    Some(stream),
                    tauri::Url::parse(&format!("http://{address}/#rsi-launch={ticket}"))
                        .map_err(error)?,
                )))
            }
            rsi_web_control::Reply::WakeRequested {} => Ok(None),
            rsi_web_control::Reply::Error { message } => Err(message),
            _ => Err("Host did not publish a Desktop listener".into()),
        }
    })
}

fn show_main(app: &tauri::AppHandle) {
    if let Some(window) = app.get_webview_window("main") {
        let _ = window.unminimize();
        let _ = window.show();
        let _ = window.set_focus();
    }
}

fn create_window(
    root: tauri::Url,
    launch: tauri::Url,
    data: std::path::PathBuf,
    owner: Arc<Bridge>,
) -> Result<tauri::App<tauri::Wry>, String> {
    let setup_owner = owner.clone();
    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_clipboard_manager::init())
        .manage(owner)
        .on_menu_event(|app, event| {
            let id = event.id().as_ref();
            #[cfg(windows)]
            if id == "rsi-edit-delete" {
                if let Some(window) = app.get_webview_window("main") {
                    let _ = window.eval("document.execCommand('delete')");
                }
                return;
            }
            tray::menu_event(app, id);
        })
        .invoke_handler(tauri::generate_handler![native_bridge::rsi_bridge])
        .setup(move |app| {
            // Capabilities admit the Origin; mandatory preview CSP isolates child frames.
            app.add_capability(
                serde_json::json!({
                    "identifier":"desktop-main-document", "local":false,
                    "remote":{"urls":[root.as_str()]}, "windows":["main"],
                    "permissions":["allow-rsi-bridge"]
                })
                .to_string(),
            )?;
            let builder =
                tauri::WebviewWindowBuilder::new(app, "main", tauri::WebviewUrl::External(launch))
                    .initialization_script(setup_owner.initialization_script())
                    .on_page_load(|_, event| {
                        #[cfg(any(target_os = "linux", windows))]
                        if event.event() == tauri::webview::PageLoadEvent::Started {
                            webview_browser::release_all();
                        }
                    })
                    .title("RSIversi")
                    .inner_size(1440.0, 980.0)
                    .data_directory(data);
            #[cfg(any(windows, target_os = "linux"))]
            let builder = builder.decorations(false);
            #[cfg(windows)]
            let builder = builder.additional_browser_args(
                "--disable-extensions --disable-background-networking --disk-cache-size=16777216 \
                 --disable-features=msWebOOUI,msPdfOOUI,Prerender2,BackForwardCache",
            );
            #[cfg(windows)]
            {
                let navigation = setup_owner.clone();
                builder
                    .on_navigation(move |url| recovery::navigate(&navigation, url))
                    .build()?
                    .with_webview(move |view| {
                        use webview2_com::Microsoft::Web::WebView2::Win32::ICoreWebView2Settings3;
                        use windows::core::Interface as _;
                        // SAFETY: The controller is live on this UI apartment.
                        // All acquired COM interfaces are released before returning.
                        #[allow(unsafe_code)]
                        let shortcuts = unsafe {
                            view.controller()
                                .CoreWebView2()
                                .and_then(|web| web.Settings())
                                .and_then(|settings| settings.cast::<ICoreWebView2Settings3>())
                                .and_then(|settings| {
                                    settings.SetAreBrowserAcceleratorKeysEnabled(false)
                                })
                        };
                        if let Err(error) = shortcuts {
                            eprintln!("desktop: cannot disable browser accelerators: {error}");
                        }
                        if let Err(error) = recovery::install(&view, setup_owner) {
                            eprintln!("desktop: cannot set up renderer recovery: {error}");
                        }
                    })?;
            }
            #[cfg(not(any(target_os = "linux", windows)))]
            builder
                .on_navigation(move |url| {
                    native_bridge::admits_navigation(&setup_owner.origin, url)
                })
                .build()?;
            #[cfg(target_os = "linux")]
            {
                builder
                    .build()?
                    .with_webview(move |view| webkit::configure(&view.inner(), setup_owner))?;
            }
            Ok(())
        })
        .build(tauri::generate_context!())
        .map_err(error)
}

async fn watch_listener(stream: &mut (impl tokio::io::AsyncRead + Unpin), mut wake: impl FnMut()) {
    let mut bytes = [0; 256];
    while let Ok(count) = stream.read(&mut bytes).await {
        if count == 0 {
            break;
        }
        if bytes[..count].contains(&rsi_web_control::DESKTOP_WAKE) {
            wake();
        }
    }
}
#[cfg(test)]
mod listener_tests {
    #[tokio::test]
    async fn only_a_focus_notification_wakes_the_window_and_eof_ends_the_lease() {
        use tokio::io::AsyncWriteExt as _;
        let (mut reader, mut writer) = tokio::io::duplex(16);
        writer.write_all(b"noise").await.unwrap();
        let count = std::cell::Cell::new(0_u8);
        let wait = super::watch_listener(&mut reader, || count.set(count.get() + 1));
        tokio::pin!(wait);
        assert!(
            tokio::time::timeout(std::time::Duration::from_millis(20), &mut wait)
                .await
                .is_err()
        );
        assert_eq!(count.get(), 0);
        writer
            .write_all(&[rsi_web_control::DESKTOP_WAKE])
            .await
            .unwrap();
        drop(writer);
        tokio::time::timeout(std::time::Duration::from_secs(1), wait)
            .await
            .unwrap();
        assert_eq!(count.get(), 1);
    }
}
