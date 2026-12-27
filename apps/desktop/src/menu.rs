//! The document can open one of three fixed menus. Only a user selection
//! produces a command. No terminal menu item generates a synthetic keystroke.
use rsi_desktop_bridge::{MenuKind, MenuLocale};
use tauri::Webview;
use tokio::sync::oneshot;

type Labels = [&'static str; 8];
type Item = (&'static str, Labels);
type Choice = Option<&'static str>;

const COPY: Labels = [
    "Copy",
    "复制",
    "コピー",
    "Copiar",
    "Copier",
    "Kopieren",
    "Копировать",
    "Copiar",
];
const PASTE: Labels = [
    "Paste",
    "粘贴",
    "貼り付け",
    "Pegar",
    "Coller",
    "Einfügen",
    "Вставить",
    "Colar",
];
const ALL: Labels = [
    "Select All",
    "全选",
    "すべて選択",
    "Seleccionar todo",
    "Tout sélectionner",
    "Alles auswählen",
    "Выделить всё",
    "Selecionar tudo",
];

fn items(kind: MenuKind) -> &'static [Item] {
    match kind {
        MenuKind::Application => &[
            (
                "new",
                [
                    "New Session",
                    "新建会话",
                    "新規セッション",
                    "Nueva sesión",
                    "Nouvelle session",
                    "Neue Sitzung",
                    "Новый сеанс",
                    "Nova sessão",
                ],
            ),
            (
                "settings",
                [
                    "Settings",
                    "设置",
                    "設定",
                    "Configuración",
                    "Paramètres",
                    "Einstellungen",
                    "Настройки",
                    "Configurações",
                ],
            ),
            (
                "shortcuts",
                [
                    "Keyboard shortcuts",
                    "快捷键",
                    "キーボードショートカット",
                    "Atajos de teclado",
                    "Raccourcis clavier",
                    "Tastenkürzel",
                    "Сочетания клавиш",
                    "Atalhos de teclado",
                ],
            ),
            (
                "quit",
                [
                    "Quit",
                    "退出",
                    "終了",
                    "Salir",
                    "Quitter",
                    "Beenden",
                    "Выйти",
                    "Sair",
                ],
            ),
        ],
        MenuKind::Terminal => &[("copy", COPY), ("paste", PASTE), ("select_all", ALL)],
        MenuKind::Edit => &[
            (
                "Undo",
                [
                    "Undo",
                    "撤销",
                    "元に戻す",
                    "Deshacer",
                    "Annuler",
                    "Rückgängig",
                    "Отменить",
                    "Desfazer",
                ],
            ),
            (
                "Redo",
                [
                    "Redo",
                    "重做",
                    "やり直す",
                    "Rehacer",
                    "Rétablir",
                    "Wiederholen",
                    "Повторить",
                    "Refazer",
                ],
            ),
            (
                "Cut",
                [
                    "Cut",
                    "剪切",
                    "切り取り",
                    "Cortar",
                    "Couper",
                    "Ausschneiden",
                    "Вырезать",
                    "Recortar",
                ],
            ),
            ("Copy", COPY),
            ("Paste", PASTE),
            (
                "Delete",
                [
                    "Delete",
                    "删除",
                    "削除",
                    "Eliminar",
                    "Supprimer",
                    "Löschen",
                    "Удалить",
                    "Excluir",
                ],
            ),
            ("SelectAll", ALL),
        ],
    }
}

fn label(locale: MenuLocale, item: &Item) -> &'static str {
    item.1[locale as usize]
}

#[cfg(target_os = "linux")]
pub(super) async fn show(
    webview: &Webview,
    menu: MenuKind,
    x: u16,
    y: u16,
    locale: MenuLocale,
) -> Result<Choice, String> {
    use gtk::{gdk, prelude::*};
    use std::{cell::Cell, rc::Rc};
    use webkit2gtk::WebViewExt as _;

    let (done, closed) = oneshot::channel();
    webview
        .with_webview(move |platform| {
            let view = platform.inner();
            let Some(window) = view.window() else {
                return;
            };
            let scale = view.scale_factor();
            let anchor = gdk::Rectangle::new(i32::from(x) / scale, i32::from(y) / scale, 1, 1);
            let popup = gtk::Menu::builder().attach_widget(&view).build();
            let choice = Rc::new(Cell::new(None));
            for item in items(menu) {
                let command = item.0;
                if matches!(command, "Cut" | "SelectAll" | "quit") {
                    popup.append(&gtk::SeparatorMenuItem::new());
                }
                let entry = gtk::MenuItem::with_label(label(locale, item));
                if menu == MenuKind::Edit {
                    // GTK predefined menu roles synthesize keystrokes and omit undo/redo.
                    let editor = view.clone();
                    entry.connect_activate(move |_| editor.execute_editing_command(command));
                } else {
                    let choice = choice.clone();
                    entry.connect_activate(move |_| choice.set(Some(command)));
                }
                popup.append(&entry);
            }
            let done = Cell::new(Some(done));
            popup.connect_selection_done(move |menu| {
                menu.detach();
                if let Some(sender) = done.take() {
                    let _ = sender.send(choice.get());
                }
            });
            popup.show_all();
            let pointer = window
                .display()
                .default_seat()
                .and_then(|seat| seat.pointer());
            let mut trigger = gdk::Event::new(gdk::EventType::ButtonPress);
            trigger.set_device(pointer.as_ref());
            popup.popup_at_rect(
                &window,
                &anchor,
                gdk::Gravity::NorthWest,
                gdk::Gravity::NorthWest,
                Some(&trigger),
            );
        })
        .map_err(crate::error)?;
    closed.await.map_err(crate::error)
}

#[cfg(windows)]
pub(super) async fn show(
    webview: &Webview,
    menu: MenuKind,
    x: u16,
    y: u16,
    locale: MenuLocale,
) -> Result<Choice, String> {
    let window = webview.window();
    let (done, closed) = oneshot::channel();
    webview
        .run_on_main_thread(move || {
            let result = if menu == MenuKind::Edit {
                use tauri::{PhysicalPosition, menu::MenuBuilder};
                let text = |index: usize| label(locale, &items(menu)[index]);
                let point = PhysicalPosition::new(i32::from(x), i32::from(y));
                MenuBuilder::new(&window)
                    .undo_with_text(text(0))
                    .redo_with_text(text(1))
                    .separator()
                    .cut_with_text(text(2))
                    .copy_with_text(text(3))
                    .paste_with_text(text(4))
                    .text("rsi-edit-delete", text(5))
                    .separator()
                    .select_all_with_text(text(6))
                    .build()
                    .and_then(|menu| window.popup_menu_at(&menu, point))
                    .map(|()| None)
                    .map_err(crate::error)
            } else {
                popup(&window, menu, x, y, locale)
            };
            let _ = done.send(result);
        })
        .map_err(crate::error)?;
    closed.await.map_err(crate::error)?
}

#[cfg(windows)]
#[allow(unsafe_code)]
fn popup(
    window: &tauri::Window,
    menu: MenuKind,
    x: u16,
    y: u16,
    locale: MenuLocale,
) -> Result<Choice, String> {
    use windows::{
        Win32::{
            Foundation::POINT,
            Graphics::Gdi::ClientToScreen,
            UI::WindowsAndMessaging::{
                AppendMenuW, CreatePopupMenu, DestroyMenu, MF_SEPARATOR, MF_STRING, TPM_NONOTIFY,
                TPM_RETURNCMD, TrackPopupMenu,
            },
        },
        core::{HSTRING, PCWSTR},
    };
    let hwnd = window.hwnd().map_err(crate::error)?;
    let mut point = POINT {
        x: x.into(),
        y: y.into(),
    };
    // SAFETY: This runs on the window's UI thread. The live HWND and point
    // remain valid across the synchronous popup. AppendMenuW copies labels
    // before temporary strings drop. The fresh menu is destroyed on all paths.
    unsafe {
        ClientToScreen(hwnd, &mut point)
            .ok()
            .map_err(crate::error)?;
        let handle = CreatePopupMenu().map_err(crate::error)?;
        let selected = (|| -> windows::core::Result<Choice> {
            for (index, item) in items(menu).iter().enumerate() {
                if item.0 == "quit" {
                    AppendMenuW(handle, MF_SEPARATOR, 0, PCWSTR::null())?;
                }
                AppendMenuW(
                    handle,
                    MF_STRING,
                    index + 1,
                    &HSTRING::from(label(locale, item)),
                )?;
            }
            let id = TrackPopupMenu(
                handle,
                TPM_RETURNCMD | TPM_NONOTIFY,
                point.x,
                point.y,
                None,
                hwnd,
                None,
            );
            Ok(usize::try_from(id.0)
                .ok()
                .and_then(|id| id.checked_sub(1))
                .and_then(|idx| items(menu).get(idx))
                .map(|item| item.0))
        })();
        let _ = DestroyMenu(handle);
        selected.map_err(crate::error)
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn menus_follow_the_eight_wire_locales() {
        use super::*;
        let settings = &items(MenuKind::Application)[1];
        for (language, text) in [
            ("en", "Settings"),
            ("zh-CN", "设置"),
            ("ja", "設定"),
            ("es", "Configuración"),
            ("fr", "Paramètres"),
            ("de", "Einstellungen"),
            ("ru", "Настройки"),
            ("pt", "Configurações"),
        ] {
            let locale = serde_json::from_value(serde_json::json!(language)).unwrap();
            assert_eq!(label(locale, settings), text);
        }
    }

    #[test]
    fn terminal_actions_never_trigger_editing_keys() {
        let keys: Vec<_> = super::items(super::MenuKind::Terminal)
            .iter()
            .map(|item| item.0)
            .collect();
        assert_eq!(keys, ["copy", "paste", "select_all"]);
    }
}
