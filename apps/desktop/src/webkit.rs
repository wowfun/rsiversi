//! Linux workbench `WebKit` configuration.
#![allow(unsafe_code)]

use std::ffi::{CStr, c_char, c_int, c_uint, c_void};
use webkit2gtk::{
    CacheModel, InputMethodContextExt as _, NavigationPolicyDecision,
    NavigationPolicyDecisionExt as _, PolicyDecisionExt as _, PolicyDecisionType,
    ResponsePolicyDecision, ResponsePolicyDecisionExt as _, URIRequestExt as _, WebContextExt as _,
    WebView, WebViewExt as _,
    ffi::WebKitSettings,
    glib::{Cast as _, object::ObjectType as _},
};

const SIDEBAR_BROWSER_FRAME_PREFIX: &str = "rsi-sidebar-browser-";

// SAFETY: These signatures match WebKitFeature.h and WebKitSettings.h in the
// same webkit2gtk-4.1 library that owns the WebView. List and feature pointers
// stay opaque and are only passed back to their respective WebKit functions.
unsafe extern "C" {
    fn webkit_settings_get_all_features() -> *mut c_void;
    fn webkit_feature_list_get_length(list: *mut c_void) -> c_uint;
    fn webkit_feature_list_get(list: *mut c_void, index: c_uint) -> *mut c_void;
    fn webkit_feature_get_identifier(feature: *mut c_void) -> *const c_char;
    fn webkit_settings_set_feature_enabled(
        settings: *mut WebKitSettings,
        feature: *mut c_void,
        enabled: c_int,
    );
    fn webkit_feature_list_unref(list: *mut c_void);
}

fn install_navigation_policy(view: &WebView, expected_origin: tauri::Url) {
    view.connect_decide_policy(move |_view, decision, kind| match kind {
        PolicyDecisionType::NavigationAction => {
            let Some(policy) = decision.dynamic_cast_ref::<NavigationPolicyDecision>() else {
                return false;
            };
            let Some(mut action) = policy.navigation_action() else {
                decision.ignore();
                return true;
            };
            let Some(uri) = action.request().and_then(|request| request.uri()) else {
                decision.ignore();
                return true;
            };
            let is_browser_child = action
                .frame_name()
                .is_some_and(|name| name.as_str().starts_with(SIDEBAR_BROWSER_FRAME_PREFIX));
            let allowed = tauri::Url::parse(uri.as_str()).is_ok_and(|parsed| {
                if is_browser_child {
                    crate::native_bridge::admits_sidebar_browser_navigation(
                        &expected_origin,
                        &parsed,
                    )
                } else {
                    crate::native_bridge::admits_navigation(&expected_origin, &parsed)
                }
            });
            if allowed {
                decision.use_();
            } else {
                decision.ignore();
            }
            true
        }
        PolicyDecisionType::Response => {
            let Some(policy) = decision.dynamic_cast_ref::<ResponsePolicyDecision>() else {
                return false;
            };
            if !policy.is_main_frame_main_resource() {
                return false;
            }
            let allowed = policy
                .request()
                .and_then(|request| request.uri())
                .and_then(|uri| tauri::Url::parse(uri.as_str()).ok())
                .is_some_and(|parsed| {
                    crate::native_bridge::admits_navigation(&expected_origin, &parsed)
                });
            if !allowed {
                decision.ignore();
                return true;
            }
            false
        }
        _ => false,
    });
}

pub fn configure(view: &WebView, expected_origin: tauri::Url) {
    install_navigation_policy(view, expected_origin);
    // Wry disables inline preedit, which leaves the editor blank while IBus composes.
    if let Some(input) = view.input_method_context() {
        input.set_enable_preedit(true);
    }
    if let Some(context) = view.context() {
        context.set_cache_model(CacheModel::DocumentViewer);
    }
    let settings = view.settings().expect("WebKitWebView owns its settings");
    // SAFETY: Tauri invokes this on the GTK thread. WebKit returns an owned
    // list, whose in-range features and NUL-terminated identifiers remain
    // valid until the final unref. The settings reference outlives all calls.
    unsafe {
        let list = webkit_settings_get_all_features();
        for i in 0..webkit_feature_list_get_length(list) {
            let feature = webkit_feature_list_get(list, i);
            let id = CStr::from_ptr(webkit_feature_get_identifier(feature));
            if matches!(
                id.to_bytes(),
                b"StorageAPI" | b"FileSystem" | b"AccessHandle" | b"FileSystemWritableStream"
            ) {
                webkit_settings_set_feature_enabled(settings.as_ptr(), feature, 1);
            }
        }
        webkit_feature_list_unref(list);
    }
}
