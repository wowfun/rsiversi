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

fn clock_time_ns(clock_id: libc::clockid_t) -> Option<u64> {
    let mut ts = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    // SAFETY: `ts` is a valid stack-allocated `timespec` written by the kernel
    // for the process/thread CPU-time clock constants passed here.
    let rc = unsafe { libc::clock_gettime(clock_id, &raw mut ts) };
    if rc != 0 {
        return None;
    }
    let secs = u64::try_from(ts.tv_sec).ok()?;
    let nsecs = u64::try_from(ts.tv_nsec).ok()?;
    Some(secs.saturating_mul(1_000_000_000).saturating_add(nsecs))
}

fn read_non_trimmer_cpu_units() -> Option<u64> {
    let proc_ns = clock_time_ns(libc::CLOCK_PROCESS_CPUTIME_ID)?;
    let trimmer_ns = clock_time_ns(libc::CLOCK_THREAD_CPUTIME_ID).unwrap_or(0);
    Some(proc_ns.saturating_sub(trimmer_ns) / 3_000_000)
}

fn read_process_memory_pages() -> Option<(u64, u64)> {
    use std::io::Read as _;
    let mut file = std::fs::File::open("/proc/self/statm").ok()?;
    let mut buf = [0_u8; 128];
    let len = file.read(&mut buf).ok()?;
    let text = std::str::from_utf8(&buf[..len]).ok()?;
    let mut fields = text.split_ascii_whitespace();
    let _size = fields.next()?;
    let resident = fields.next()?.parse::<u64>().ok()?;
    let file_pages = fields.next()?.parse::<u64>().ok()?;
    Some((resident, file_pages))
}

/// Trims unused glibc allocator arenas and releases clean, non-RELRO read-only
/// file-backed pages of `/proc/self/exe` from Desktop's page tables.
pub fn release_cold_startup_memory() {
    if let Some(profile) = cached_exe_vma_profile()
        && let Ok(file) = std::fs::File::open("/proc/self/smaps")
    {
        use std::io::BufRead as _;
        let mut reader = std::io::BufReader::with_capacity(8192, file);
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
        let mut raw_line = String::with_capacity(256);
        loop {
            raw_line.clear();
            let Ok(read_bytes) = reader.read_line(&mut raw_line) else {
                break;
            };
            if read_bytes == 0 {
                break;
            }
            let line = raw_line.trim_end_matches(['\r', '\n']);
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
        drop(raw_line);
        drop(reader);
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
    // SAFETY: `malloc_trim(0)` releases free allocator arena pages (including temporary
    // `smaps` reader buffers) without affecting live memory.
    unsafe {
        let _ = libc::malloc_trim(0);
    }
}

pub fn schedule_post_startup_memory_trim() {
    let _ = std::thread::Builder::new()
        .name("idle-trim".into())
        .stack_size(128 * 1024)
        .spawn(|| {
            let mut prev_cpu = read_non_trimmer_cpu_units().unwrap_or(0);
            let mut trimmed_cpu: Option<u64> = None;
            let mut trimmed_pages: Option<(u64, u64)> = None;
            let mut quiet_windows = 0_u8;
            let mut elevated_ticks = 0_u8;
            let is_elevated = |baseline: Option<(u64, u64)>, current: (u64, u64)| {
                baseline.is_none_or(|(_base_res, base_file)| {
                    current.1 > base_file.saturating_add(96)
                })
            };
            loop {
                let current_before = read_process_memory_pages().unwrap_or((0, 0));
                let needs_trim = is_elevated(trimmed_pages, current_before);
                let sleep_ms = if !needs_trim && trimmed_cpu == Some(prev_cpu) {
                    60
                } else {
                    35
                };
                std::thread::sleep(std::time::Duration::from_millis(sleep_ms));
                let Some(cpu) = read_non_trimmer_cpu_units() else {
                    return;
                };
                let pages = read_process_memory_pages().unwrap_or((0, 0));
                let elevated = is_elevated(trimmed_pages, pages);
                if elevated {
                    trimmed_cpu = None;
                    elevated_ticks = elevated_ticks.saturating_add(1);
                } else {
                    elevated_ticks = 0;
                }
                if cpu != prev_cpu {
                    prev_cpu = cpu;
                    trimmed_cpu = None;
                    quiet_windows = 0;
                    if elevated_ticks < 5 {
                        continue;
                    }
                } else {
                    if trimmed_cpu == Some(cpu) {
                        continue;
                    }
                    quiet_windows = quiet_windows.saturating_add(1);
                    if quiet_windows < 2 && elevated_ticks < 5 {
                        continue;
                    }
                }
                release_cold_startup_memory();
                let settled = read_non_trimmer_cpu_units().unwrap_or(cpu);
                prev_cpu = settled;
                trimmed_cpu = Some(settled);
                trimmed_pages = read_process_memory_pages();
                quiet_windows = 0;
                elevated_ticks = 0;
            }
        });
}
