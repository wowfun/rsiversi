//! An ephemeral `WebKit` context shared by open tabs of one workspace.
#![allow(unsafe_code)]

use super::{BrowserAction, BrowserBounds, Load, Rc, TABS, Tab, Url, guest_url};
use crate::error;
use gtk::{gio, glib, prelude::*};
use std::{
    cell::{Cell, OnceCell},
    ptr,
    rc::Weak,
};
use webkit2gtk::{
    AuthenticationRequestExt as _, BackForwardListItem, BackForwardListItemExt as _, CacheModel,
    DownloadExt as _, FileChooserRequestExt as _, LoadEvent, NavigationPolicyDecision,
    NavigationPolicyDecisionExt, PermissionRequestExt as _, PolicyDecisionExt as _,
    PolicyDecisionType, ResponsePolicyDecision, ResponsePolicyDecisionExt as _, URIRequestExt as _,
    WebContext, WebContextExt as _, WebView, WebViewExt as _, ffi,
};

pub(super) struct Profile {
    context: WebContext,
    save_started: Cell<bool>,
    filter: OnceCell<HostFilter>,
}

struct HostFilter(ptr::NonNull<ffi::WebKitUserContentFilter>);

impl Drop for HostFilter {
    fn drop(&mut self) {
        // SAFETY: The profile owns the reference returned by save_finish.
        // Each content manager retained its own reference on this GTK thread.
        unsafe { ffi::webkit_user_content_filter_unref(self.0.as_ptr()) }
    }
}

pub(super) fn profile(_: u32) -> Profile {
    let context = WebContext::new_ephemeral();
    context.set_cache_model(CacheModel::DocumentViewer);
    context.connect_download_started(|_, download| download.cancel());
    Profile {
        context,
        save_started: Cell::new(false),
        filter: OnceCell::new(),
    }
}

pub(super) fn external(url: &Url) -> Result<(), String> {
    gio::AppInfo::launch_default_for_uri(url.as_str(), None::<&gio::AppLaunchContext>)
        .map_err(error)
}

pub(super) struct View {
    viewport: gtk::Overlay,
    guest: WebView,
}

impl Drop for View {
    fn drop(&mut self) {
        self.guest.stop_loading();
        if let Some(parent) = self
            .viewport
            .parent()
            .and_then(|p| p.downcast::<gtk::Overlay>().ok())
        {
            parent.remove(&self.viewport);
        }
    }
}

#[allow(
    clippy::unnecessary_wraps,
    reason = "Same interface as WebView2, whose layout and navigation calls can fail."
)]
impl View {
    pub(super) fn has_focus(&self) -> bool {
        self.guest.has_focus()
    }

    pub(super) fn layout(&self, bounds: Option<BrowserBounds>) -> Result<(), String> {
        let viewport = &self.viewport;
        let Some(bounds) = bounds else {
            viewport.hide();
            return Ok(());
        };
        let scale = viewport.scale_factor();
        viewport.set_margin_start(i32::from(bounds.x) / scale);
        viewport.set_margin_top(i32::from(bounds.y) / scale);
        viewport.set_size_request(
            i32::from(bounds.width) / scale,
            i32::from(bounds.height) / scale,
        );
        viewport.show();
        Ok(())
    }

    pub(super) fn navigate(&self, url: &Url) -> Result<(), String> {
        self.guest.load_uri(url.as_str());
        Ok(())
    }

    pub(super) fn history(&self, action: &BrowserAction) -> Result<(), String> {
        match action {
            BrowserAction::Back {} => self.guest.go_back(),
            BrowserAction::Forward {} => self.guest.go_forward(),
            BrowserAction::Reload {} => self.guest.reload(),
            _ => return Err("Unsupported browser action".into()),
        }
        Ok(())
    }
}

// WebKitGTK asynchronously retries an unhandled guest key against the
// focused widget. That widget may now be the workbench. GDK timestamps
// are serial 32-bit milliseconds shared by both widgets on this UI thread.
thread_local! {
    static GUEST_KEY_TIME: Cell<Option<u32>> = const {Cell::new(None)};
}

fn reject_guest_replay(_: &WebView, event: &gtk::gdk::EventKey) -> glib::Propagation {
    let time = event.time();
    (time != 0
        && GUEST_KEY_TIME
            .get()
            .is_some_and(|last| last.wrapping_sub(time) < (1 << 31)))
    .into()
}

fn overlay(main: &WebView) -> Result<gtk::Overlay, String> {
    let parent = main.parent().ok_or("No workbench container")?;
    if let Ok(overlay) = parent.clone().downcast::<gtk::Overlay>() {
        return Ok(overlay);
    }
    let container = parent
        .downcast::<gtk::Box>()
        .map_err(|_| "Missing workbench layout")?;
    // Tauri's borderless resize handlers require main.parent().parent()
    // to be the GTK window. Replace its single content box with the overlay.
    let window = container
        .parent()
        .and_then(|widget| widget.downcast::<gtk::Window>().ok())
        .ok_or("Missing workbench window")?;
    main.connect_key_press_event(reject_guest_replay);
    main.connect_key_release_event(reject_guest_replay);
    let overlay = gtk::Overlay::new();
    container.remove(main);
    window.remove(&container);
    overlay.add(main);
    window.add(&overlay);
    overlay.show();
    Ok(overlay)
}

fn shortcuts(view: &WebView, tab: &Rc<Tab>) {
    use gtk::gdk::{ModifierType as Gdk, keys::constants};
    use tao::keyboard::ModifiersState as Mods;
    let target = Rc::downgrade(tab);
    view.connect_key_press_event(move |_, event| {
        GUEST_KEY_TIME.set(Some(event.time()));
        let Some(tab) = target.upgrade() else {
            return glib::Propagation::Proceed;
        };
        let state = event.state();
        if event.is_modifier()
            || state.contains(Gdk::MOD5_MASK)
            || (constants::dead_grave..=constants::dead_greek).contains(&event.keyval())
        {
            tab.keys.borrow_mut().reset();
            return glib::Propagation::Proceed;
        }
        let mut modifiers = Mods::empty();
        modifiers.set(Mods::SHIFT, state.contains(Gdk::SHIFT_MASK));
        modifiers.set(Mods::CONTROL, state.contains(Gdk::CONTROL_MASK));
        modifiers.set(Mods::ALT, state.contains(Gdk::MOD1_MASK));
        modifiers.set(
            Mods::SUPER,
            state.intersects(Gdk::SUPER_MASK | Gdk::MOD4_MASK),
        );
        tab.key_down(u32::from(event.hardware_keycode()), modifiers)
            .into()
    });
    let target = Rc::downgrade(tab);
    view.connect_key_release_event(move |_, event| {
        GUEST_KEY_TIME.set(Some(event.time()));
        target
            .upgrade()
            .is_some_and(|tab| {
                tab.keys
                    .borrow_mut()
                    .release(u32::from(event.hardware_keycode()))
            })
            .into()
    });
    let target = Rc::downgrade(tab);
    view.connect_focus_out_event(move |_, _| {
        if let Some(tab) = target.upgrade() {
            tab.keys.borrow_mut().reset();
        }
        glib::Propagation::Proceed
    });
}

fn secure(view: &WebView, tab: &Rc<Tab>) {
    shortcuts(view, tab);
    let current = Rc::downgrade(tab);
    view.connect_decide_policy(move |_, decision, kind| {
        let request = match kind {
            PolicyDecisionType::NewWindowAction | PolicyDecisionType::NavigationAction => decision
                .dynamic_cast_ref::<NavigationPolicyDecision>()
                .and_then(NavigationPolicyDecisionExt::navigation_action)
                .and_then(|action| action.request()),
            PolicyDecisionType::Response => {
                let Some(response) = decision
                    .dynamic_cast_ref::<ResponsePolicyDecision>()
                    .filter(|response| response.is_main_frame_main_resource())
                else {
                    return false;
                };
                response.request()
            }
            _ => return false,
        };
        if let Some(tab) = current.upgrade()
            && let Some(uri) = request.and_then(|request| request.uri())
        {
            if kind == PolicyDecisionType::NewWindowAction {
                tab.popup(&uri);
            } else if guest_url(&tab.origin, &uri).is_some() {
                return false;
            }
        }
        decision.ignore();
        true
    });
    view.connect_permission_request(|_, request| {
        request.deny();
        true
    });
    view.connect_authenticate(|_, request| {
        request.cancel();
        true
    });
    view.connect_run_file_chooser(|_, request| {
        request.cancel();
        true
    });
    view.connect_script_dialog(|_, _| true);
    view.connect_enter_fullscreen(|_| true);
}

fn observe(view: &WebView, tab: &Rc<Tab>) {
    let current = Rc::downgrade(tab);
    let notify = move |view: &WebView, url: Option<&str>, load| {
        if let Some(tab) = current.upgrade() {
            let url = url.and_then(|value| guest_url(&tab.origin, value));
            tab.notify(
                url.as_ref(),
                view.can_go_back(),
                view.can_go_forward(),
                load,
            );
        }
    };
    let document = Rc::new(Cell::new(Load::Finished));
    let phase = document.clone();
    let failure = notify.clone();
    view.connect_load_failed(move |view, _, uri, error| {
        phase.set(Load::Failed);
        // A superseded request reports cancellation during the new load.
        if view.is_loading() && error.matches(webkit2gtk::NetworkError::Cancelled) {
            return true;
        }
        // WebKit may already have restored the previous document's URI.
        failure(view, Some(uri), Load::Failed);
        true
    });
    let phase = document.clone();
    let changed = notify.clone();
    view.connect_load_changed(move |view, event| {
        let load = match event {
            LoadEvent::Started => Load::Started,
            LoadEvent::Finished => Load::Finished,
            _ => return,
        };
        let previous = phase.replace(load);
        if event == LoadEvent::Finished && matches!(previous, Load::Failed) {
            return;
        }
        changed(view, view.uri().as_deref(), load);
    });
    // Same-document history traversal changes is-loading without a document
    // load. An in-page history edit can change only the URI while idle.
    let in_page = move |view: &WebView| {
        if matches!(document.get(), Load::Finished) && !view.is_loading() {
            notify(view, view.uri().as_deref(), Load::Finished);
        }
    };
    view.connect_is_loading_notify(in_page.clone());
    view.connect_uri_notify(in_page);
    // A pushState with the current URI can change history without either
    // property notification. Other pushes publish their new URI next.
    if let Some(history) = view.back_forward_list() {
        let current = Rc::downgrade(tab);
        history.connect_local("changed", false, move |args| {
            let tab = current.upgrade()?;
            let view = &tab.child.get()?.guest;
            if !view.is_loading()
                && let Ok(added) = args[1].get::<BackForwardListItem>()
                && added.uri() == view.uri()
            {
                tab.notify(
                    None,
                    view.can_go_back(),
                    view.can_go_forward(),
                    Load::Finished,
                );
            }
            None
        });
    }
    let current = Rc::downgrade(tab);
    view.connect_web_process_terminated(move |_, _| {
        if let Some(tab) = current.upgrade() {
            tab.failed();
        }
    });
}

// WebKit's navigation policy does not see subresource requests. Install a
// network content rule before the first load, including for Fetch and XHR.
fn host_rules(port: u16) -> glib::Bytes {
    let rules = [
        r"127\.[0-9]+\.[0-9]+\.[0-9]+",
        r"0\.0\.0\.0",
        r"\[::\]",
        r"localhost\.?",
        r"[^/]*\.localhost\.?",
        r"\[::1\]",
        r"\[::ffff:7f[0-9a-f][0-9a-f]:[0-9a-f]+\]",
        r"\[::ffff:0:0\]",
    ]
    .map(|host| {
        serde_json::json!({
            "trigger":{"url-filter":format!(r"^[a-z]+://([^/]*@)?{host}:{port}/")},
            "action":{"type":"block"}
        })
    });
    glib::Bytes::from_owned(serde_json::to_vec(&rules).expect("content rules"))
}

struct Loading {
    profile: Weak<Profile>,
    parent: WebView,
    _store: tempfile::TempDir,
}

pub(super) fn create(
    platform: &tauri::webview::PlatformWebview,
    tab: &Rc<Tab>,
) -> Result<(), String> {
    use glib::translate::ToGlibPtr as _;
    if let Some(filter) = tab.profile.filter.get() {
        return attach(&platform.inner(), tab, filter);
    }
    // The profile can outlive its original opener during tab eviction.
    // Its single save completion serves all surviving peers.
    if tab.profile.save_started.replace(true) {
        return Ok(());
    }
    let store = tempfile::tempdir().map_err(error)?;
    let path =
        std::ffi::CString::new(store.path().as_os_str().as_encoded_bytes()).map_err(error)?;
    let rules = host_rules(
        tab.origin
            .port_or_known_default()
            .ok_or("Host port unavailable")?,
    );
    let loading = Box::new(Loading {
        profile: Rc::downgrade(&tab.profile),
        parent: platform.inner(),
        _store: store,
    });
    // SAFETY: The store takes a NUL-terminated directory path. Its async save
    // retains the store and immutable bytes until its one completion callback
    // on this GTK context. That callback owns the boxed state from this point.
    unsafe {
        let store = ffi::webkit_user_content_filter_store_new(path.as_ptr());
        ffi::webkit_user_content_filter_store_save(
            store,
            c"rsi".as_ptr(),
            rules.to_glib_none().0,
            ptr::null_mut(),
            Some(filtered),
            Box::into_raw(loading).cast(),
        );
        glib::gobject_ffi::g_object_unref(store.cast());
    }
    Ok(())
}

unsafe extern "C" fn filtered(
    source: *mut glib::gobject_ffi::GObject,
    result: *mut gio::ffi::GAsyncResult,
    data: glib::ffi::gpointer,
) {
    // SAFETY: save invokes this callback once with the same store, completed
    // GAsyncResult and unique Box pointer. Errors are indicated by a null filter.
    let (loading, filter) = unsafe {
        (
            Box::from_raw(data.cast::<Loading>()),
            ffi::webkit_user_content_filter_store_save_finish(
                source.cast(),
                result,
                ptr::null_mut(),
            ),
        )
    };
    let filter = ptr::NonNull::new(filter).map(HostFilter);
    let Some(profile) = loading.profile.upgrade() else {
        return;
    };
    let filter = filter.map(|filter| profile.filter.get_or_init(|| filter));
    // Release the registry borrow before WebKit can run callbacks.
    let peers = TABS.with_borrow(|tabs| {
        tabs.values()
            .filter(|tab| Rc::ptr_eq(&tab.profile, &profile))
            .cloned()
            .collect::<Vec<_>>()
    });
    for tab in peers {
        if filter.is_none_or(|filter| attach(&loading.parent, &tab, filter).is_err()) {
            tab.failed();
        }
    }
}

fn attach(parent: &WebView, tab: &Rc<Tab>, filter: &HostFilter) -> Result<(), String> {
    let manager = webkit2gtk::UserContentManager::new();
    // SAFETY: Both pointers are live on this GTK thread. WebKit permits
    // multiple managers to retain the same immutable content filter.
    unsafe { ffi::webkit_user_content_manager_add_filter(manager.as_ptr(), filter.0.as_ptr()) }
    let view = WebView::builder()
        .web_context(&tab.profile.context)
        .user_content_manager(&manager)
        .build();
    secure(&view, tab);
    observe(&view, tab);
    // GTK size requests are minimums. WebKit can prefer its old width after
    // a split. An overlay child fills the viewport without sizing it.
    let viewport = gtk::Overlay::new();
    viewport.set_halign(gtk::Align::Start);
    viewport.set_valign(gtk::Align::Start);
    viewport.set_no_show_all(true);
    viewport.add_overlay(&view);
    view.show();
    overlay(parent)?.add_overlay(&viewport);
    tab.ready(View {
        viewport,
        guest: view,
    })
}
