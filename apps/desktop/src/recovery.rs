//! A script-free fallback when the main renderer has exited.
use crate::{native_bridge::Bridge, webview_browser};
use std::sync::Arc;
use tauri::Url;

fn page(origin: &Url) -> String {
    // Use just the already admitted loopback origin, never the launch fragment.
    include_str!("recovery.html").replace("$ROOT", &origin.origin().ascii_serialization())
}

pub(super) fn navigate(owner: &Bridge, target: &Url) -> bool {
    if crate::native_bridge::admits_navigation(&owner.origin, target) {
        return true;
    }
    if target.scheme() != "about" || !owner.in_recovery() {
        return false;
    }
    match target.as_str() {
        "about:blank" => true,
        "about:blank?quit" => {
            owner.stop.cancel();
            false
        }
        _ => false,
    }
}

fn renderer_gone(owner: &Bridge) -> Option<String> {
    if !owner.begin_recovery() {
        return None;
    }
    webview_browser::release_all();
    Some(page(&owner.origin))
}

#[cfg(target_os = "linux")]
pub(super) fn install(view: &webkit2gtk::WebView, owner: Arc<Bridge>) {
    use webkit2gtk::WebViewExt as _;
    view.connect_web_process_terminated(move |view, _| {
        if let Some(document) = renderer_gone(&owner) {
            view.load_html(&document, None);
        }
    });
}

#[cfg(windows)]
#[allow(unsafe_code)]
pub(super) fn install(
    platform: &tauri::webview::PlatformWebview,
    owner: Arc<Bridge>,
) -> windows::core::Result<()> {
    use webview2_com::{
        Microsoft::Web::WebView2::Win32::{
            COREWEBVIEW2_PROCESS_FAILED_KIND_BROWSER_PROCESS_EXITED as BROWSER,
            COREWEBVIEW2_PROCESS_FAILED_KIND_RENDER_PROCESS_EXITED as RENDERER,
        },
        ProcessFailedEventHandler,
    };
    use windows::core::HSTRING;
    let mut token = 0;
    // SAFETY: The main UI apartment owns the controller and its callbacks. The
    // failure kind out pointer is a valid local. NavigateToString consumes the
    // temporary UTF-16 page synchronously and starts a new renderer.
    unsafe {
        let web = platform.controller().CoreWebView2()?;
        web.add_ProcessFailed(
            &ProcessFailedEventHandler::create(Box::new(move |view, args| {
                let (Some(view), Some(args)) = (view, args) else {
                    return Ok(());
                };
                let mut kind = RENDERER;
                args.ProcessFailedKind(&mut kind)?;
                if kind == BROWSER {
                    owner.stop.cancel();
                } else if kind == RENDERER {
                    if let Some(document) = renderer_gone(&owner) {
                        if let Err(error) = view.NavigateToString(&HSTRING::from(document)) {
                            owner.stop.cancel();
                            return Err(error);
                        }
                    }
                }
                Ok(())
            })),
            &mut token,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recovery_contains_only_the_ticket_free_root_and_local_actions() {
        let url = Url::parse("http://127.0.0.1:8877/document/?ignored#private-ticket").unwrap();
        let html = page(&url);
        assert!(html.contains(r#"href="http://127.0.0.1:8877/""#));
        assert!(html.contains(r#"href="about:blank?quit""#));
        for text in ["private-ticket", "ignored", "<script", "__RSI_DESKTOP"] {
            assert!(!html.contains(text));
        }
    }

    #[tokio::test]
    async fn recovery_can_close_without_allowing_a_live_frame_to_quit() {
        let origin = Url::parse("http://127.0.0.1:8877/").unwrap();
        let owner = Arc::new(Bridge::new(origin, tokio::runtime::Handle::current(), None));
        let quit = Url::parse("about:blank?quit").unwrap();
        assert!(!navigate(&owner, &quit));
        assert!(!owner.stop.is_cancelled());
        assert!(renderer_gone(&owner).is_some());
        assert!(!navigate(&owner, &quit));
        assert!(owner.stop.is_cancelled());
    }
}
