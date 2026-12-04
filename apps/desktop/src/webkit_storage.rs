//! WebKitGTK 2.42's feature API is newer than the GTK3 Rust bindings.
#![allow(unsafe_code)]

use std::ffi::{CStr, c_char, c_int, c_uint, c_void};
use webkit2gtk::{WebView, WebViewExt as _, ffi::WebKitSettings, glib::object::ObjectType as _};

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

pub fn enable(view: &WebView) {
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
