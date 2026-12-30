//! External browser tabs live entirely on the native UI thread. Only the workbench
//! owns a Tauri Webview, so a guest cannot inherit its scripts or IPC handler.
use rsi_desktop_bridge::{BrowserAction, BrowserBounds, WorkspaceId, guest_url};
use std::{
    cell::{Cell, OnceCell, RefCell},
    collections::BTreeMap,
    rc::Rc,
};
use tauri::{Url, Webview, webview::PlatformWebview};
use tokio::sync::oneshot;

mod keyboard;
use keyboard::Keyboard;
#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "linux")]
use linux as platform;
#[cfg(windows)]
mod windows;
#[cfg(windows)]
use windows as platform;

thread_local! {
    static TABS: RefCell<BTreeMap<u32, Rc<Tab>>> = const { RefCell::new(BTreeMap::new()) };
}

#[derive(Clone, Copy)]
enum Load {
    Started,
    Finished,
    Failed,
}

struct Tab {
    id: u32,
    main: Webview,
    origin: Url,
    workspace: WorkspaceId,
    profile: Rc<platform::Profile>,
    bounds: Cell<Option<BrowserBounds>>,
    pending: RefCell<Option<Url>>,
    child: OnceCell<platform::View>,
    keys: RefCell<Keyboard>,
}

impl Tab {
    fn return_focus(&self) {
        if self.child.get().is_some_and(platform::View::has_focus) {
            let _ = self.main.set_focus();
        }
    }

    fn layout(&self, bounds: Option<BrowserBounds>) -> Result<(), String> {
        if bounds.is_none() {
            self.return_focus();
        }
        self.bounds.set(bounds);
        if let Some(child) = self.child.get() {
            child.layout(bounds)?;
        }
        Ok(())
    }

    fn ready(&self, view: platform::View) -> Result<(), String> {
        view.layout(self.bounds.get())?;
        let url = self.pending.take().expect("first navigation");
        let child = self.child.get_or_init(|| view);
        child.navigate(&url)
    }

    fn notify(&self, url: Option<&str>, back: bool, forward: bool, load: Load) {
        let detail = serde_json::json!({
            "tab":self.id, "url":url.and_then(|url| guest_url(&self.origin,url)).as_ref().map(Url::as_str),
            "back":back, "forward":forward, "busy":matches!(load, Load::Started), "failed":matches!(load, Load::Failed)
        });
        let _ = self.main.eval(format!(
            "window.dispatchEvent(new CustomEvent('rsi-browser', {{detail:{detail}}}))"
        ));
    }

    fn popup(&self, raw: &str) {
        if self.bounds.get().is_none() {
            return;
        }
        if let Some(url) = guest_url(&self.origin, raw) {
            let detail = serde_json::json!({"tab":self.id, "url":url.as_str()});
            let _ = self.main.eval(format!(
                "window.dispatchEvent(new CustomEvent('rsi-browser-open-requested', {{detail:{detail}}}))"
            ));
        }
    }

    fn failed(&self) {
        self.return_focus();
        self.notify(None, false, false, Load::Failed);
        TABS.with_borrow_mut(|tabs| tabs.remove(&self.id));
    }
}

fn reserve_guest() -> Result<(), String> {
    let released = TABS.with_borrow_mut(|tabs| -> Result<_, String> {
        if tabs.len() < 2 {
            return Ok(None);
        }
        let id = tabs
            .values()
            .find(|tab| tab.bounds.get().is_none())
            .ok_or("Two browser tabs are already visible")?
            .id;
        Ok(tabs.remove(&id))
    })?;
    if let Some(tab) = released {
        let _ = tab.main.eval(format!(
            "window.dispatchEvent(new CustomEvent('rsi-browser', {{detail:{{tab:{},released:true}}}}))",tab.id
        ));
    }
    Ok(())
}

pub(super) fn release_all() {
    drop(TABS.take());
}

pub(super) async fn dispatch(
    main: &Webview,
    origin: &Url,
    id: u32,
    action: BrowserAction,
) -> Result<(), String> {
    let (sender, result) = oneshot::channel();
    let parent = main.clone();
    let origin = origin.clone();
    main.with_webview(move |platform| {
        let _ = sender.send(apply(&platform, parent, origin, id, action));
    })
    .map_err(crate::error)?;
    result.await.map_err(crate::error)?
}

fn apply(
    platform: &PlatformWebview,
    main: Webview,
    origin: Url,
    id: u32,
    action: BrowserAction,
) -> Result<(), String> {
    let target =
        |url: &str| guest_url(&origin, url).ok_or_else(|| "Blocked browser address".to_owned());
    if let BrowserAction::External { url } = action {
        return platform::external(&target(&url)?);
    }
    if let BrowserAction::Close {} = action {
        if let Some(tab) = TABS.with_borrow_mut(|tabs| tabs.remove(&id)) {
            tab.return_focus();
        }
        return Ok(());
    }
    let tab = TABS.with_borrow(|tabs| tabs.get(&id).cloned());
    if let BrowserAction::Open {
        workspace,
        url,
        setup,
    } = action
    {
        let url = target(&url)?;
        if let Some(tab) = tab {
            if tab.workspace != workspace {
                return Err("Browser workspace changed".into());
            }
            if let Some(setup) = setup {
                tab.keys
                    .replace(Keyboard::new(setup.shortcuts, setup.recording));
                tab.layout(setup.bounds)?;
            } else {
                tab.keys.borrow_mut().reset();
            }
            if let Some(child) = tab.child.get() {
                return child.navigate(&url);
            }
            tab.pending.replace(Some(url));
            return Ok(());
        }
        let setup = setup.ok_or("Browser tab closed")?;
        let profile = TABS
            .with_borrow(|tabs| {
                tabs.values()
                    .find(|t| t.workspace == workspace)
                    .map(|t| t.profile.clone())
            })
            .unwrap_or_else(|| Rc::new(platform::profile(id)));
        reserve_guest()?;
        let tab = Rc::new(Tab {
            id,
            origin,
            main,
            workspace,
            profile,
            bounds: Cell::new(setup.bounds),
            pending: RefCell::new(Some(url)),
            child: OnceCell::new(),
            keys: RefCell::new(Keyboard::new(setup.shortcuts, setup.recording)),
        });
        TABS.with_borrow_mut(|tabs| tabs.insert(id, tab.clone()));
        if let Err(error) = platform::create(platform, &tab) {
            TABS.with_borrow_mut(|tabs| tabs.remove(&id));
            return Err(error);
        }
        return Ok(());
    }
    let tab = tab.ok_or("Browser tab closed")?;
    if let BrowserAction::Shortcuts {
        bindings,
        recording,
    } = action
    {
        tab.keys.replace(Keyboard::new(bindings, recording));
        return Ok(());
    }
    if let BrowserAction::Layout { bounds } = action {
        if bounds.is_none() {
            tab.keys.borrow_mut().reset();
        }
        return tab.layout(bounds);
    }
    tab.child
        .get()
        .ok_or("Browser tab is loading")?
        .history(&action)
}
