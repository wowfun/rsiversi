//! An `InPrivate` `WebView2` profile scoped to a group of open workspace tabs.
//! The child is a raw controller. It never installs Wry's initialization scripts.
#![allow(unsafe_code)]

use super::{BrowserAction, BrowserBounds, Load, Rc, Tab, Url, guest_url};
use crate::error;
use rsi_desktop_bridge::is_host_endpoint;
use std::cell::Cell;
use webview2_com::{
    AcceleratorKeyPressedEventHandler, BasicAuthenticationRequestedEventHandler,
    CreateCoreWebView2ControllerCompletedHandler, DownloadStartingEventHandler,
    FocusChangedEventHandler, HistoryChangedEventHandler,
    Microsoft::Web::WebView2::Win32::{
        COREWEBVIEW2_PERMISSION_STATE_DENY, COREWEBVIEW2_PHYSICAL_KEY_STATUS,
        COREWEBVIEW2_WEB_ERROR_STATUS_CONNECTION_ABORTED,
        COREWEBVIEW2_WEB_ERROR_STATUS_OPERATION_CANCELED, COREWEBVIEW2_WEB_ERROR_STATUS_UNKNOWN,
        COREWEBVIEW2_WEB_RESOURCE_CONTEXT_ALL, COREWEBVIEW2_WEB_RESOURCE_REQUEST_SOURCE_KINDS_ALL,
        ICoreWebView2, ICoreWebView2_4, ICoreWebView2_10, ICoreWebView2_22,
        ICoreWebView2Controller, ICoreWebView2Environment, ICoreWebView2Environment10,
        ICoreWebView2Settings4,
    },
    NavigationCompletedEventHandler, NavigationStartingEventHandler,
    NewWindowRequestedEventHandler, PermissionRequestedEventHandler, ProcessFailedEventHandler,
    WebResourceRequestedEventHandler, take_pwstr,
};
use windows::{
    Win32::{
        Foundation::{HWND, RECT},
        UI::{
            Input::KeyboardAndMouse::GetFocus,
            Shell::ShellExecuteW,
            WindowsAndMessaging::{
                CreateWindowExW, DestroyWindow, HWND_TOP, IsChild, SW_HIDE, SW_SHOWNORMAL,
                SWP_NOACTIVATE, SWP_SHOWWINDOW, SetWindowPos, ShowWindow, WINDOW_EX_STYLE,
                WS_CHILD, WS_CLIPCHILDREN, WS_CLIPSIBLINGS,
            },
        },
    },
    core::{BOOL, HSTRING, Interface as _, PCWSTR, PWSTR, Result as ComResult, w},
};

pub(super) type Profile = HSTRING;

pub(super) fn profile(id: u32) -> Profile {
    HSTRING::from(format!("RSI-Guest-{id}"))
}

pub(super) fn external(url: &Url) -> Result<(), String> {
    // SAFETY: The sole target is an admitted HTTP(S) URL. All UTF-16 strings
    // live through this call. There are no shell arguments or working directory.
    let result = unsafe {
        ShellExecuteW(
            None,
            w!("open"),
            &HSTRING::from(url.as_str()),
            PCWSTR::null(),
            PCWSTR::null(),
            SW_SHOWNORMAL,
        )
    };
    if result.0 as isize > 32 {
        Ok(())
    } else {
        Err("Cannot open the system browser".into())
    }
}

// Controllers sharing Wry's parent can sit behind its full-window controller.
// Own the viewport and its stacking order without relying on Chromium classes.
struct Viewport(HWND);

impl Drop for Viewport {
    fn drop(&mut self) {
        // SAFETY: Creation, completion and tab disposal run on the window thread.
        // This wrapper owns only the child created below, never Wry's parent.
        unsafe {
            let _ = DestroyWindow(self.0);
        }
    }
}

pub(super) struct View {
    viewport: Viewport,
    controller: ICoreWebView2Controller,
    web: ICoreWebView2,
    navigation: Cell<Option<u64>>,
}

impl Drop for View {
    fn drop(&mut self) {
        // SAFETY: The tab is owned and destroyed on the controller's UI apartment.
        // Close unregisters all event callbacks and removes the native child.
        unsafe {
            let _ = self.controller.Close();
        }
    }
}

impl View {
    pub(super) fn has_focus(&self) -> bool {
        // SAFETY: Query the current UI input queue and the live child viewport
        // on its owning thread. Neither borrowed HWND leaves this call.
        unsafe {
            let focused = GetFocus();
            focused == self.viewport.0 || IsChild(self.viewport.0, focused).as_bool()
        }
    }

    pub(super) fn layout(&self, bounds: Option<BrowserBounds>) -> Result<(), String> {
        // SAFETY: Both windows belong to the current UI thread. Workbench
        // bounds are physical client pixels, the controller fills its parent.
        unsafe {
            if let Some(rect) = bounds {
                let width = i32::from(rect.width);
                let height = i32::from(rect.height);
                self.controller
                    .SetBounds(RECT {
                        left: 0,
                        top: 0,
                        right: width,
                        bottom: height,
                    })
                    .map_err(error)?;
                SetWindowPos(
                    self.viewport.0,
                    Some(HWND_TOP),
                    i32::from(rect.x),
                    i32::from(rect.y),
                    width,
                    height,
                    SWP_SHOWWINDOW | SWP_NOACTIVATE,
                )
                .map_err(error)?;
            } else {
                let _ = ShowWindow(self.viewport.0, SW_HIDE);
            }
            self.controller
                .SetIsVisible(bounds.is_some())
                .map_err(error)
        }
    }

    pub(super) fn navigate(&self, url: &Url) -> Result<(), String> {
        // Replacing a pending request can cancel it before the new
        // NavigationStarting event. Retire that completion now.
        self.navigation.set(None);
        // SAFETY: Navigate consumes the live UTF-16 address on this UI thread.
        unsafe {
            self.web
                .Navigate(&HSTRING::from(url.as_str()))
                .map_err(error)
        }
    }

    pub(super) fn history(&self, action: &BrowserAction) -> Result<(), String> {
        // SAFETY: All actions use this tab's live UI-apartment COM reference.
        unsafe {
            match action {
                BrowserAction::Back {} => self.web.GoBack(),
                BrowserAction::Forward {} => self.web.GoForward(),
                BrowserAction::Reload {} => {
                    self.navigation.set(None);
                    self.web.Reload()
                }
                _ => return Err("Unsupported browser action".into()),
            }
            .map_err(error)
        }
    }
}

pub(super) fn create(
    platform: &tauri::webview::PlatformWebview,
    tab: &Rc<Tab>,
) -> Result<(), String> {
    let environment = platform.environment();
    let factory: ICoreWebView2Environment10 = environment.cast().map_err(error)?;
    // SAFETY: Wry owns a live parent on this UI thread. STATIC is a system
    // window class with no application callback or creation data. The new
    // child starts hidden and is owned by the completion, then the view.
    let viewport = unsafe {
        let mut parent = HWND::default();
        platform
            .controller()
            .ParentWindow(&raw mut parent)
            .map_err(error)?;
        Viewport(
            CreateWindowExW(
                WINDOW_EX_STYLE::default(),
                w!("STATIC"),
                PCWSTR::null(),
                WS_CHILD | WS_CLIPCHILDREN | WS_CLIPSIBLINGS,
                0,
                0,
                0,
                0,
                Some(parent),
                None,
                None,
                None,
            )
            .map_err(error)?,
        )
    };
    let hwnd = viewport.0;
    let weak = Rc::downgrade(tab);
    let completed = CreateCoreWebView2ControllerCompletedHandler::create(Box::new(
        move |result, controller| {
            let Some(tab) = weak.upgrade() else {
                if let Some(controller) = controller {
                    // SAFETY: The tab closed before its UI-thread completion.
                    unsafe {
                        controller.Close()?;
                    }
                }
                return Ok(());
            };
            if let (Ok(()), Some(controller)) = (result, controller)
                && let Ok(view) = configure(&tab, &environment, controller, viewport)
                && tab.ready(view).is_ok()
            {
                return Ok(());
            }
            tab.failed();
            Ok(())
        },
    ));
    // SAFETY: The UI apartment owns the factory. WebView2 retains the
    // options and completion through creation, keeping the child HWND alive.
    unsafe {
        let options = factory
            .CreateCoreWebView2ControllerOptions()
            .map_err(error)?;
        options
            .SetProfileName(tab.profile.as_ref())
            .map_err(error)?;
        options.SetIsInPrivateModeEnabled(true).map_err(error)?;
        factory
            .CreateCoreWebView2ControllerWithOptions(hwnd, &options, &completed)
            .map_err(error)
    }
}

fn configure(
    tab: &Rc<Tab>,
    env: &ICoreWebView2Environment,
    controller: ICoreWebView2Controller,
    viewport: Viewport,
) -> ComResult<View> {
    // SAFETY: A successful controller completion hands out a live WebView2
    // reference. All calls and retained handlers run on its UI apartment.
    // Output arguments are initialized locals and COM owns registered handlers
    // until controller.Close. Event arguments are used only in their callback.
    unsafe {
        let web = controller.CoreWebView2()?;
        let view = View {
            viewport,
            controller,
            web,
            navigation: Cell::new(None),
        };
        let web = &view.web;
        let settings = web.Settings()?.cast::<ICoreWebView2Settings4>()?;
        settings.SetIsWebMessageEnabled(false)?;
        settings.SetAreHostObjectsAllowed(false)?;
        settings.SetAreDevToolsEnabled(false)?;
        settings.SetAreDefaultScriptDialogsEnabled(false)?;
        settings.SetIsPasswordAutosaveEnabled(false)?;
        settings.SetIsGeneralAutofillEnabled(false)?;
        settings.SetIsStatusBarEnabled(false)?;
        settings.SetAreBrowserAcceleratorKeysEnabled(false)?;
        shortcuts(&view.controller, tab)?;
        let mut token = 0;
        let current = Rc::downgrade(tab);
        web.add_NewWindowRequested(
            &NewWindowRequestedEventHandler::create(Box::new(move |_, args| {
                if let Some(a) = args {
                    a.SetHandled(true)?;
                    if let Some(tab) = current.upgrade() {
                        let mut uri = PWSTR::null();
                        // WebView2 owns the callback, and transfers this PWSTR exactly once.
                        a.Uri(&raw mut uri)?;
                        tab.popup(&take_pwstr(uri));
                    }
                }
                Ok(())
            })),
            &raw mut token,
        )?;
        web.add_PermissionRequested(
            &PermissionRequestedEventHandler::create(Box::new(|_, args| {
                if let Some(a) = args {
                    a.SetState(COREWEBVIEW2_PERMISSION_STATE_DENY)?;
                }
                Ok(())
            })),
            &raw mut token,
        )?;
        web.cast::<ICoreWebView2_4>()?.add_DownloadStarting(
            &DownloadStartingEventHandler::create(Box::new(|_, args| {
                if let Some(a) = args {
                    a.SetCancel(true)?;
                }
                Ok(())
            })),
            &raw mut token,
        )?;
        web.cast::<ICoreWebView2_10>()?
            .add_BasicAuthenticationRequested(
                &BasicAuthenticationRequestedEventHandler::create(Box::new(|_, args| {
                    if let Some(a) = args {
                        a.SetCancel(true)?;
                    }
                    Ok(())
                })),
                &raw mut token,
            )?;
        let current = Rc::downgrade(tab);
        web.add_ProcessFailed(
            &ProcessFailedEventHandler::create(Box::new(move |_, _| {
                if let Some(tab) = current.upgrade() {
                    tab.failed();
                }
                Ok(())
            })),
            &raw mut token,
        )?;
        guard_requests(web, env, &tab.origin)?;
        observe(web, tab)?;
        Ok(view)
    }
}

fn shortcuts(controller: &ICoreWebView2Controller, tab: &Rc<Tab>) -> ComResult<()> {
    use tao::keyboard::ModifiersState as Mods;
    use windows::Win32::UI::Input::KeyboardAndMouse::{
        GetKeyState, VIRTUAL_KEY, VK_CONTROL, VK_LWIN, VK_MENU, VK_PROCESSKEY, VK_RMENU, VK_RWIN,
        VK_SHIFT,
    };

    let mut token = 0;
    let target = Rc::downgrade(tab);
    // SAFETY: Handlers are registered on the controller's UI apartment with
    // valid local out parameters. The synchronous key-state read belongs to
    // the same input queue. No callback retains the borrowed event arguments.
    unsafe {
        controller.add_LostFocus(
            &FocusChangedEventHandler::create(Box::new(move |_, _| {
                if let Some(tab) = target.upgrade() {
                    tab.keys.borrow_mut().reset();
                }
                Ok(())
            })),
            &raw mut token,
        )?;
        let target = Rc::downgrade(tab);
        controller.add_AcceleratorKeyPressed(
            &AcceleratorKeyPressedEventHandler::create(Box::new(move |_, args| {
                let (Some(tab), Some(args)) = (target.upgrade(), args) else {
                    return Ok(());
                };
                let mut status = COREWEBVIEW2_PHYSICAL_KEY_STATUS::default();
                args.PhysicalKeyStatus(&raw mut status)?;
                let code = if status.IsExtendedKey.as_bool() {
                    status.ScanCode | 0xE000
                } else {
                    status.ScanCode
                };
                if status.IsKeyReleased.as_bool() {
                    return args.SetHandled(tab.keys.borrow_mut().release(code));
                }
                let mut key = 0;
                args.VirtualKey(&raw mut key)?;
                let down = |k: VIRTUAL_KEY| GetKeyState(i32::from(k.0)) < 0;
                if key == u32::from(VK_PROCESSKEY.0) || down(VK_RMENU) && down(VK_CONTROL) {
                    tab.keys.borrow_mut().reset();
                    return Ok(());
                }
                let mut modifiers = Mods::empty();
                modifiers.set(Mods::CONTROL, down(VK_CONTROL));
                modifiers.set(Mods::SHIFT, down(VK_SHIFT));
                modifiers.set(Mods::ALT, down(VK_MENU));
                modifiers.set(Mods::SUPER, down(VK_LWIN) || down(VK_RWIN));
                args.SetHandled(tab.key_down(code, modifiers))
            })),
            &raw mut token,
        )
    }
}

fn guard_requests(
    web: &ICoreWebView2,
    env: &ICoreWebView2Environment,
    origin: &Url,
) -> ComResult<()> {
    let origin = origin.clone();
    let env = env.clone();
    let pattern = HSTRING::from(format!(
        "*:{}/*",
        origin.port_or_known_default().expect("Host port")
    ));
    // SAFETY: The UI thread owns the interfaces and WebView2 retains the
    // registration. Each PWSTR is a WebView2-allocated result consumed once by
    // take_pwstr. A blocked response has no stream and copies both literals.
    unsafe {
        web.cast::<ICoreWebView2_22>()?
            .AddWebResourceRequestedFilterWithRequestSourceKinds(
                &pattern,
                COREWEBVIEW2_WEB_RESOURCE_CONTEXT_ALL,
                COREWEBVIEW2_WEB_RESOURCE_REQUEST_SOURCE_KINDS_ALL,
            )?;
        let mut token = 0;
        web.add_WebResourceRequested(
            &WebResourceRequestedEventHandler::create(Box::new(move |_, args| {
                if let Some(args) = args {
                    let mut uri = PWSTR::null();
                    args.Request()?.Uri(&raw mut uri)?;
                    let value = take_pwstr(uri);
                    if Url::parse(&value).is_ok_and(|url| is_host_endpoint(&origin, &url)) {
                        let response =
                            env.CreateWebResourceResponse(None, 403, w!("Forbidden"), w!(""))?;
                        args.SetResponse(&response)?;
                    }
                }
                Ok(())
            })),
            &raw mut token,
        )
    }
}

fn observe(web: &ICoreWebView2, tab: &Rc<Tab>) -> ComResult<()> {
    let mut token = 0;
    let current = Rc::downgrade(tab);
    // SAFETY: Event arguments and sender interfaces are used only on the
    // owning apartment. The out parameters have exact types. Each returned
    // PWSTR is freed once by take_pwstr before returning to WebView2.
    unsafe {
        web.add_NavigationStarting(
            &NavigationStartingEventHandler::create(Box::new(move |_, args| {
                if let Some(args) = args {
                    let mut uri = PWSTR::null();
                    args.Uri(&raw mut uri)?;
                    let value = take_pwstr(uri);
                    if let Some(tab) = current.upgrade()
                        && let Some(child) = tab.child.get()
                        && let Some(url) = guest_url(&tab.origin, &value)
                    {
                        let mut id = 0;
                        args.NavigationId(&raw mut id)?;
                        child.navigation.set(Some(id));
                        tab.notify(Some(&url), false, false, Load::Started);
                    } else {
                        args.SetCancel(true)?;
                    }
                }
                Ok(())
            })),
            &raw mut token,
        )?;
        let changed = |tab: &Tab, web: &ICoreWebView2, load| -> ComResult<()> {
            let (mut back, mut forward) = (BOOL::default(), BOOL::default());
            web.CanGoBack(&raw mut back)?;
            web.CanGoForward(&raw mut forward)?;
            // A failed load can restore the previous document's Source.
            let url = if matches!(load, Load::Finished) {
                let mut uri = PWSTR::null();
                web.Source(&raw mut uri)?;
                guest_url(&tab.origin, &take_pwstr(uri))
            } else {
                None
            };
            tab.notify(url.as_ref(), back.as_bool(), forward.as_bool(), load);
            Ok(())
        };
        let current = Rc::downgrade(tab);
        web.add_HistoryChanged(
            &HistoryChangedEventHandler::create(Box::new(move |web, _| {
                if let (Some(tab), Some(web)) = (current.upgrade(), web)
                    && let Some(child) = tab.child.get()
                    && child.navigation.get().is_none()
                {
                    changed(&tab, &web, Load::Finished)?;
                }
                Ok(())
            })),
            &raw mut token,
        )?;
        let current = Rc::downgrade(tab);
        web.add_NavigationCompleted(
            &NavigationCompletedEventHandler::create(Box::new(move |web, args| {
                if let (Some(tab), Some(web), Some(args)) = (current.upgrade(), web, args)
                    && let Some(child) = tab.child.get()
                {
                    let mut id = 0;
                    args.NavigationId(&raw mut id)?;
                    if child.navigation.get() != Some(id) {
                        return Ok(());
                    }
                    child.navigation.set(None);
                    let mut ok = BOOL::default();
                    args.IsSuccess(&raw mut ok)?;
                    if !ok.as_bool() {
                        // A page can stop or replace a pending request. Both
                        // leave its current document and history available.
                        let mut status = COREWEBVIEW2_WEB_ERROR_STATUS_UNKNOWN;
                        args.WebErrorStatus(&raw mut status)?;
                        if !matches!(
                            status,
                            COREWEBVIEW2_WEB_ERROR_STATUS_CONNECTION_ABORTED
                                | COREWEBVIEW2_WEB_ERROR_STATUS_OPERATION_CANCELED
                        ) {
                            return changed(&tab, &web, Load::Failed);
                        }
                    }
                    changed(&tab, &web, Load::Finished)?;
                }
                Ok(())
            })),
            &raw mut token,
        )
    }
}
