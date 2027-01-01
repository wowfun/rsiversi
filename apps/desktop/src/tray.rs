//! The tray is optional. A close must always leave a way back to the window.

use crate::{error, native_bridge::Bridge, show_main};
use rsi_desktop_bridge::MenuLocale;
use std::sync::Arc;
use tauri::{
    AppHandle, Manager as _,
    menu::{Menu, MenuItem},
    tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent},
};

const ID: &str = "rsi-main";
const SHOW: &str = "rsi-tray-show";
const QUIT: &str = "rsi-tray-quit";

pub(super) fn menu_event(app: &AppHandle, id: &str) {
    match id {
        SHOW => show_main(app),
        QUIT => app.state::<Arc<Bridge>>().request_close(app),
        _ => {}
    }
}

fn install(app: &AppHandle, locale: MenuLocale) -> Result<(), String> {
    let (open, exit) = match locale {
        MenuLocale::English => ("Show RSIversi", "Quit RSIversi"),
        MenuLocale::Chinese => ("显示 RSIversi", "退出 RSIversi"),
        MenuLocale::Japanese => ("RSIversi を表示", "RSIversi を終了"),
        MenuLocale::Spanish => ("Mostrar RSIversi", "Salir de RSIversi"),
        MenuLocale::French => ("Afficher RSIversi", "Quitter RSIversi"),
        MenuLocale::German => ("RSIversi anzeigen", "RSIversi beenden"),
        MenuLocale::Russian => ("Показать RSIversi", "Выйти из RSIversi"),
        MenuLocale::Portuguese => ("Mostrar RSIversi", "Sair do RSIversi"),
    };
    let show = MenuItem::with_id(app, SHOW, open, true, None::<&str>).map_err(error)?;
    let quit = MenuItem::with_id(app, QUIT, exit, true, None::<&str>).map_err(error)?;
    let menu = Menu::with_items(app, &[&show, &quit]).map_err(error)?;
    let icon = app.default_window_icon().ok_or("Missing Desktop icon")?;
    TrayIconBuilder::with_id(ID)
        .icon(icon.clone())
        .tooltip("RSIversi")
        .menu(&menu)
        .show_menu_on_left_click(false)
        .on_tray_icon_event(|tray, event| {
            if matches!(
                event,
                TrayIconEvent::Click {
                    button: MouseButton::Left,
                    button_state: MouseButtonState::Up,
                    ..
                }
            ) {
                show_main(tray.app_handle());
            }
        })
        .build(app)
        .map_err(error)?;
    Ok(())
}

#[cfg_attr(
    not(target_os = "linux"),
    expect(
        clippy::unused_async,
        reason = "Only Linux probes the tray on a blocking worker."
    )
)]
pub(super) async fn set(app: &AppHandle, enabled: bool, locale: MenuLocale) -> Result<(), String> {
    let previous = app.remove_tray_by_id(ID).is_some();
    let result = if enabled {
        #[cfg(target_os = "linux")]
        let app = app.clone();
        #[cfg(target_os = "linux")]
        {
            tauri::async_runtime::spawn_blocking(move || {
                if !linux::available(false) {
                    return Err("No Linux system tray".to_owned());
                }
                let _library = linux::indicator()?;
                install(&app, locale)
            })
            .await
            .map_err(error)?
        }
        #[cfg(not(target_os = "linux"))]
        install(app, locale)
    } else {
        Ok(())
    };
    if previous
        && (!enabled || result.is_err())
        && app
            .get_webview_window("main")
            .is_some_and(|w| matches!(w.is_visible(), Ok(false)))
    {
        show_main(app);
    }
    result
}

pub(super) fn close_window(app: &AppHandle, owner: &Arc<Bridge>) {
    if app.tray_by_id(ID).is_none() {
        #[cfg(target_os = "linux")]
        if owner
            .tray_requested
            .load(std::sync::atomic::Ordering::Relaxed)
        {
            minimize(app, owner);
            return;
        }
        owner.request_close(app);
        return;
    }
    #[cfg(target_os = "linux")]
    {
        let app = app.clone();
        let owner = owner.clone();
        tauri::async_runtime::spawn_blocking(move || {
            if linux::available(true) && app.tray_by_id(ID).is_some() {
                hide(&app, &owner);
            } else {
                minimize(&app, &owner);
            }
        });
    }
    #[cfg(not(target_os = "linux"))]
    hide(app, owner);
}

#[cfg(target_os = "linux")]
fn minimize(app: &AppHandle, owner: &Arc<Bridge>) {
    if app
        .get_webview_window("main")
        .is_none_or(|window| window.minimize().is_err())
    {
        owner.request_close(app);
    }
}

fn hide(app: &AppHandle, owner: &Arc<Bridge>) {
    if app
        .get_webview_window("main")
        .is_none_or(|window| window.hide().is_err())
    {
        owner.request_close(app);
    }
}

#[cfg(target_os = "linux")]
mod linux {
    #![allow(unsafe_code)]
    use gtk::{
        gio,
        glib::{ToVariant as _, VariantDict},
    };

    // The tray backend panics when neither optional runtime is installed.
    pub(super) fn indicator() -> Result<libloading::Library, String> {
        for name in ["libayatana-appindicator3.so.1", "libappindicator3.so.1"] {
            // SAFETY: These are the same GTK 3 system libraries and ABI names as
            // libappindicator-sys uses. No symbols escape and the handle stays
            // live until that backend has acquired its own library reference.
            if let Ok(library) = unsafe { libloading::Library::new(name) } {
                return Ok(library);
            }
        }
        Err("No AppIndicator runtime".into())
    }

    pub(super) fn available(require_item: bool) -> bool {
        const WATCHER: &str = "org.kde.StatusNotifierWatcher";
        let Ok(bus) = gio::bus_get_sync(gio::BusType::Session, gio::Cancellable::NONE) else {
            return false;
        };
        let Ok(reply) = bus.call_sync(
            Some(WATCHER),
            "/StatusNotifierWatcher",
            "org.freedesktop.DBus.Properties",
            "GetAll",
            Some(&(WATCHER,).to_variant()),
            None,
            gio::DBusCallFlags::NO_AUTO_START,
            500,
            gio::Cancellable::NONE,
        ) else {
            return false;
        };
        let Some(properties) = reply
            .try_child_value(0)
            .filter(|v| v.type_().as_str() == "a{sv}")
        else {
            return false;
        };
        let values = VariantDict::new(Some(&properties));
        if !matches!(
            values.lookup::<bool>("IsStatusNotifierHostRegistered"),
            Ok(Some(true))
        ) {
            return false;
        }
        if !require_item {
            return true;
        }
        let Ok(Some(items)) = values.lookup::<Vec<String>>("RegisteredStatusNotifierItems") else {
            return false;
        };
        let Some(unique) = bus.unique_name() else {
            return false;
        };
        items
            .iter()
            .any(|item| owns(item, unique.as_str(), std::process::id()))
    }

    fn owns(item: &str, unique: &str, pid: u32) -> bool {
        let service = item.split(['@', '/']).next().unwrap_or_default();
        service == unique
            || service
                .strip_prefix("org.kde.StatusNotifierItem-")
                .and_then(|name| name.split_once('-'))
                .is_some_and(|(owner, _)| owner.parse::<u32>() == Ok(pid))
    }

    #[test]
    fn recognizes_own_kde_and_gnome_entries_only() {
        assert!(owns(":1.3/StatusNotifierItem", ":1.3", 21));
        assert!(owns(":1.3@/StatusNotifierItem", ":1.3", 21));
        assert!(owns(
            "org.kde.StatusNotifierItem-21-1/StatusNotifierItem",
            ":1.3",
            21
        ));
        assert!(!owns(":1.30/StatusNotifierItem", ":1.3", 21));
        assert!(!owns(
            "org.kde.StatusNotifierItem-210-1/StatusNotifierItem",
            ":1.3",
            21
        ));
    }
}
