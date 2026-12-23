//! Linux workbench `WebKit` configuration.
#![allow(unsafe_code)]

use crate::{native_bridge::Bridge, recovery};
use std::{
    ffi::{CStr, c_char, c_int, c_uint, c_void},
    sync::Arc,
};
use webkit2gtk::{
    CacheModel, HardwareAccelerationPolicy, InputMethodContextExt as _, NavigationPolicyDecision,
    NavigationPolicyDecisionExt as _, PolicyDecisionExt as _, PolicyDecisionType,
    ResponsePolicyDecision, ResponsePolicyDecisionExt as _, SettingsExt as _, URIRequestExt as _,
    WebContextExt as _, WebView, WebViewExt as _,
    ffi::WebKitSettings,
    glib::{Cast as _, object::ObjectType as _},
};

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

fn install_navigation_policy(view: &WebView, owner: Arc<Bridge>) {
    view.connect_decide_policy(move |_view, decision, kind| match kind {
        PolicyDecisionType::NavigationAction => {
            let Some(policy) = decision.dynamic_cast_ref::<NavigationPolicyDecision>() else {
                return false;
            };
            let Some(action) = policy.navigation_action() else {
                decision.ignore();
                return true;
            };
            let Some(uri) = action.request().and_then(|request| request.uri()) else {
                decision.ignore();
                return true;
            };
            let allowed = tauri::Url::parse(uri.as_str())
                .is_ok_and(|parsed| recovery::navigate(&owner, &parsed));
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
                .is_some_and(|parsed| recovery::navigate(&owner, &parsed));
            if !allowed {
                decision.ignore();
                return true;
            }
            false
        }
        _ => false,
    });
}

pub fn configure(view: &WebView, owner: Arc<Bridge>) {
    recovery::install(view, owner.clone());
    install_navigation_policy(view, owner);
    // Wry disables inline preedit, which leaves the editor blank while IBus composes.
    if let Some(input) = view.input_method_context() {
        input.set_enable_preedit(true);
    }
    if let Some(context) = view.context() {
        context.set_cache_model(CacheModel::DocumentViewer);
    }
    let settings = view.settings().expect("WebKitWebView owns its settings");
    settings.set_hardware_acceleration_policy(HardwareAccelerationPolicy::Never);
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

#[derive(Clone, Copy)]
struct FileRange {
    start: u64,
    end: u64,
}

impl FileRange {
    fn overlaps(self, other: Self) -> bool {
        self.start < other.end && other.start < self.end
    }
}

fn elf64_cow_file_ranges(header_bytes: &[u8], page_size: u64) -> Option<Vec<FileRange>> {
    const PT_LOAD: u32 = 1;
    const PT_GNU_RELRO: u32 = 0x6474_e552;
    const PF_W: u32 = 0x2;

    if header_bytes.len() < 64
        || &header_bytes[0..4] != b"\x7fELF"
        || header_bytes[4] != 2
        || header_bytes[5] != 1
    {
        return None;
    }
    let phoff = usize::try_from(u64::from_le_bytes(header_bytes[32..40].try_into().ok()?)).ok()?;
    let phentsize = usize::from(u16::from_le_bytes(header_bytes[54..56].try_into().ok()?));
    let phnum = usize::from(u16::from_le_bytes(header_bytes[56..58].try_into().ok()?));
    if phentsize < 56 {
        return None;
    }
    let end = phoff.checked_add(phentsize.checked_mul(phnum)?)?;
    if end > header_bytes.len() {
        return None;
    }
    let page_mask = !(page_size - 1);
    let mut forbidden = Vec::new();
    for idx in 0..phnum {
        let off = phoff + idx * phentsize;
        let p_type = u32::from_le_bytes(header_bytes[off..off + 4].try_into().ok()?);
        let p_flags = u32::from_le_bytes(header_bytes[off + 4..off + 8].try_into().ok()?);
        let p_offset = u64::from_le_bytes(header_bytes[off + 8..off + 16].try_into().ok()?);
        let p_filesz = u64::from_le_bytes(header_bytes[off + 32..off + 40].try_into().ok()?);
        if (p_type == PT_LOAD && (p_flags & PF_W) != 0) || p_type == PT_GNU_RELRO {
            let start = p_offset & page_mask;
            let raw_end = p_offset.saturating_add(p_filesz);
            let aligned_end = raw_end.saturating_add(page_size - 1) & page_mask;
            if start < aligned_end {
                forbidden.push(FileRange {
                    start,
                    end: aligned_end,
                });
            }
        }
    }
    Some(forbidden)
}

struct ExeVmaProfile {
    dev: u64,
    ino: u64,
    forbidden: Vec<FileRange>,
}

fn cached_exe_vma_profile() -> Option<&'static ExeVmaProfile> {
    use std::io::Read as _;
    use std::os::unix::fs::MetadataExt as _;
    use std::sync::OnceLock;

    static PROFILE: OnceLock<Option<ExeVmaProfile>> = OnceLock::new();
    PROFILE
        .get_or_init(|| {
            // SAFETY: `sysconf(_SC_PAGESIZE)` reads the kernel page size constant.
            let page_size = unsafe { libc::sysconf(libc::_SC_PAGESIZE) };
            let page_size = u64::try_from(page_size).ok()?;
            if !page_size.is_power_of_two() {
                return None;
            }
            let meta = std::fs::metadata("/proc/self/exe").ok()?;
            let mut exe = std::fs::File::open("/proc/self/exe").ok()?;
            let mut header = [0_u8; 4096];
            let read_len = exe.read(&mut header).ok()?;
            let forbidden = elf64_cow_file_ranges(&header[..read_len], page_size)?;
            Some(ExeVmaProfile {
                dev: meta.dev(),
                ino: meta.ino(),
                forbidden,
            })
        })
        .as_ref()
}

fn read_process_cpu_ticks() -> Option<u64> {
    use std::io::Read as _;
    let mut file = std::fs::File::open("/proc/self/stat").ok()?;
    let mut buf = [0_u8; 512];
    let len = file.read(&mut buf).ok()?;
    let text = std::str::from_utf8(&buf[..len]).ok()?;
    let after_comm = text.rfind(')')?.checked_add(2)?;
    let mut fields = text.get(after_comm..)?.split_ascii_whitespace();
    let utime = fields.nth(11)?.parse::<u64>().ok()?;
    let stime = fields.next()?.parse::<u64>().ok()?;
    Some(utime.saturating_add(stime))
}

/// Trims unused glibc allocator arenas and releases clean, non-RELRO read-only
/// file-backed pages of `/proc/self/exe` from Desktop's page tables.
pub fn release_cold_startup_memory() {
    // SAFETY: `malloc_trim(0)` releases free allocator arena pages without affecting live memory.
    unsafe {
        let _ = libc::malloc_trim(0);
    }
    let Some(profile) = cached_exe_vma_profile() else {
        return;
    };
    let Ok(smaps) = std::fs::read_to_string("/proc/self/smaps") else {
        return;
    };

    let exe_dev = profile.dev;
    let exe_ino = profile.ino;
    let forbidden = &profile.forbidden;
    let mut current: Option<(usize, usize, FileRange)> = None;
    let mut tainted = false;
    let mut clean = Vec::new();
    let flush = |cand: Option<(usize, usize, FileRange)>,
                 bad: bool,
                 acc: &mut Vec<(usize, usize)>| {
        let Some((start, len, range)) = cand else {
            return;
        };
        if bad || len == 0 {
            return;
        }
        let mut intervals = vec![(0_u64, len as u64)];
        for relro in forbidden {
            if !relro.overlaps(range) {
                continue;
            }
            let cut_start = relro.start.saturating_sub(range.start);
            let cut_end = (relro.end - range.start).min(len as u64);
            let mut next = Vec::with_capacity(intervals.len() + 1);
            for (a, b) in intervals {
                let left_end = cut_start.min(b);
                if a < left_end {
                    next.push((a, left_end));
                }
                let right_start = cut_end.max(a);
                if right_start < b {
                    next.push((right_start, b));
                }
            }
            intervals = next;
            if intervals.is_empty() {
                break;
            }
        }
        for (rel_start, rel_end) in intervals {
            if let (Ok(off), Ok(sub_len)) = (
                usize::try_from(rel_start),
                usize::try_from(rel_end - rel_start),
            ) && sub_len > 0
            {
                acc.push((start + off, sub_len));
            }
        }
    };
    for line in smaps.lines() {
        let is_header = line
            .as_bytes()
            .first()
            .is_some_and(u8::is_ascii_hexdigit)
            && line.contains('-');
        if is_header {
            flush(current.take(), tainted, &mut clean);
            tainted = false;
            let mut parts = line.split_whitespace();
            let (Some(addrs), Some(perms), Some(offset_hex), Some(dev_str), Some(ino_str)) = (
                parts.next(),
                parts.next(),
                parts.next(),
                parts.next(),
                parts.next(),
            ) else {
                continue;
            };
            if perms != "r--p" && perms != "r-xp" {
                continue;
            }
            let Ok(ino) = ino_str.parse::<u64>() else {
                continue;
            };
            if ino == 0 || ino != exe_ino {
                continue;
            }
            let Some((maj_hex, min_hex)) = dev_str.split_once(':') else {
                continue;
            };
            let (Ok(maj), Ok(min)) = (
                u32::from_str_radix(maj_hex, 16),
                u32::from_str_radix(min_hex, 16),
            ) else {
                continue;
            };
            if libc::makedev(maj, min) != exe_dev {
                continue;
            }
            let Some((start_hex, end_hex)) = addrs.split_once('-') else {
                continue;
            };
            let (Ok(start), Ok(end), Ok(file_off)) = (
                usize::from_str_radix(start_hex, 16),
                usize::from_str_radix(end_hex, 16),
                u64::from_str_radix(offset_hex, 16),
            ) else {
                continue;
            };
            if end > start {
                let len = end - start;
                current = Some((
                    start,
                    len,
                    FileRange {
                        start: file_off,
                        end: file_off.saturating_add(len as u64),
                    },
                ));
            }
        } else if current.is_some()
            && let Some(rest) = line
                .strip_prefix("Private_Dirty:")
                .or_else(|| line.strip_prefix("Anonymous:"))
                .or_else(|| line.strip_prefix("AnonHugePages:"))
                .or_else(|| line.strip_prefix("Swap:"))
            && rest
                .split_whitespace()
                .next()
                .and_then(|num| num.parse::<u64>().ok())
                .unwrap_or(1)
                != 0
        {
            tainted = true;
        }
    }
    flush(current.take(), tainted, &mut clean);
    for (start, len) in clean {
        // SAFETY: Every `(start, len)` VMA is a current `/proc/self/smaps` mapping of
        // `/proc/self/exe` with private non-writable permissions (`r--p`/`r-xp`), zero
        // anonymous/private-dirty/swap pages, and file offsets disjoint from writable
        // `PT_LOAD` and `PT_GNU_RELRO` segments. `MADV_DONTNEED` drops only clean
        // file-backed page-table entries while preserving OS page-cache backing.
        unsafe {
            let _ = libc::madvise(start as *mut c_void, len, libc::MADV_DONTNEED);
        }
    }
}

pub fn schedule_post_startup_memory_trim() {
    let _ = std::thread::Builder::new()
        .name("idle-trim".into())
        .stack_size(64 * 1024)
        .spawn(|| {
            let mut prev_ticks = read_process_cpu_ticks().unwrap_or(0);
            let mut quiet_windows = 0_u8;
            for _ in 0..240 {
                std::thread::sleep(std::time::Duration::from_millis(50));
                let Some(ticks) = read_process_cpu_ticks() else {
                    return;
                };
                if ticks == prev_ticks {
                    quiet_windows = quiet_windows.saturating_add(1);
                    if quiet_windows >= 3 {
                        release_cold_startup_memory();
                        return;
                    }
                } else {
                    quiet_windows = 0;
                    prev_ticks = ticks;
                }
            }
        });
}
