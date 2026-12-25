//! Resolve a detached Host executable and hold its managed generation through readiness.
use rsi::RsiError;
use std::path::{Path, PathBuf};

pub(super) fn executable(
    selected: Option<&Path>,
) -> rsi::Result<(PathBuf, Option<rsi_build_info::GenerationLease>)> {
    let Some(selected) = selected else {
        // main already holds the invoking executable's lease.
        return Ok((
            std::env::current_exe()
                .map(rsi_workspace_path::canonical_native_path)
                .map_err(failure)?,
            None,
        ));
    };
    let path = rsi_workspace_path::canonical_native_path(selected.canonicalize().map_err(failure)?);
    let parent = path
        .parent()
        .ok_or_else(|| failure("executable has no parent"))?;
    let lease = rsi_build_info::GenerationLease::open(parent).map_err(failure)?;
    Ok((path, lease))
}

#[cfg(windows)]
pub(super) fn detach(command: &mut std::process::Command) -> rsi::Result<()> {
    use std::os::windows::process::CommandExt as _;
    use windows_sys::Win32::System::Threading::{CREATE_BREAKAWAY_FROM_JOB, DETACHED_PROCESS};
    rsi_process_native::clear_standard_handle_inheritance().map_err(failure)?;
    command.creation_flags(DETACHED_PROCESS | CREATE_BREAKAWAY_FROM_JOB);
    Ok(())
}

fn failure(error: impl std::fmt::Display) -> RsiError {
    RsiError::Boot(format!("Service Host executable: {error}"))
}

#[cfg(target_os = "linux")]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct FileRange {
    start: u64,
    end: u64,
}

#[cfg(target_os = "linux")]
impl FileRange {
    fn overlaps(self, other: Self) -> bool {
        self.start < other.end && other.start < self.end
    }
}

/// Parses ELF64 program headers to collect page-expanded file-offset ranges of
/// writable (`PF_W`) `PT_LOAD` segments and `PT_GNU_RELRO` segments so post-relocation
/// `r--p` RELRO mappings are never passed to `MADV_DONTNEED`.
#[cfg(target_os = "linux")]
fn elf64_cow_file_ranges(header_bytes: &[u8], page_size: u64) -> Option<Vec<FileRange>> {
    const PT_LOAD: u32 = 1;
    const PT_GNU_RELRO: u32 = 0x6474_e552;
    const PF_W: u32 = 0x2;

    if header_bytes.len() < 64 || &header_bytes[0..4] != b"\x7fELF" || header_bytes[4] != 2 || header_bytes[5] != 1 {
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

#[cfg(target_os = "linux")]
#[derive(Clone, Copy, Debug)]
struct CleanExeVma {
    start: usize,
    len: usize,
}

#[cfg(target_os = "linux")]
fn select_clean_exe_vmas_from_reader(
    mut smaps: impl std::io::BufRead,
    exe_dev: u64,
    exe_ino: u64,
    forbidden: &[FileRange],
) -> Vec<CleanExeVma> {
    let mut out = Vec::new();
    let mut current: Option<(usize, usize, FileRange)> = None;
    let mut dirty_or_anon = false;

    let flush = |cand: Option<(usize, usize, FileRange)>,
                 tainted: bool,
                 acc: &mut Vec<CleanExeVma>| {
        let Some((start, len, range)) = cand else {
            return;
        };
        if tainted || len == 0 {
            return;
        }
        let mut intervals = vec![(0_u64, len as u64)];
        for bad in forbidden {
            if !bad.overlaps(range) {
                continue;
            }
            let cut_start = bad.start.saturating_sub(range.start);
            let cut_end = (bad.end - range.start).min(len as u64);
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
                acc.push(CleanExeVma {
                    start: start + off,
                    len: sub_len,
                });
            }
        }
    };

    let mut raw_line = String::with_capacity(256);
    loop {
        raw_line.clear();
        let Ok(read_bytes) = smaps.read_line(&mut raw_line) else {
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
            flush(current.take(), dirty_or_anon, &mut out);
            dirty_or_anon = false;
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
            if end <= start {
                continue;
            }
            let len = end - start;
            let range = FileRange {
                start: file_off,
                end: file_off.saturating_add(len as u64),
            };
            current = Some((start, len, range));
        } else if current.is_some()
            && let Some(rest) = line
                .strip_prefix("Private_Dirty:")
                .or_else(|| line.strip_prefix("Anonymous:"))
                .or_else(|| line.strip_prefix("AnonHugePages:"))
                .or_else(|| line.strip_prefix("Swap:"))
        {
            let kb = rest
                .split_whitespace()
                .next()
                .and_then(|num| num.parse::<u64>().ok())
                .unwrap_or(1);
            if kb != 0 {
                dirty_or_anon = true;
            }
        }
    }
    flush(current.take(), dirty_or_anon, &mut out);
    out
}

#[cfg(all(test, target_os = "linux"))]
fn select_clean_exe_vmas(
    smaps: &str,
    exe_dev: u64,
    exe_ino: u64,
    forbidden: &[FileRange],
) -> Vec<CleanExeVma> {
    select_clean_exe_vmas_from_reader(
        std::io::Cursor::new(smaps.as_bytes()),
        exe_dev,
        exe_ino,
        forbidden,
    )
}

#[cfg(target_os = "linux")]
struct ExeVmaProfile {
    dev: u64,
    ino: u64,
    forbidden: Vec<FileRange>,
}

#[cfg(target_os = "linux")]
fn cached_exe_vma_profile() -> Option<&'static ExeVmaProfile> {
    use std::io::Read as _;
    use std::os::unix::fs::MetadataExt as _;
    use std::sync::OnceLock;

    static PROFILE: OnceLock<Option<ExeVmaProfile>> = OnceLock::new();
    PROFILE
        .get_or_init(|| {
            // SAFETY: `sysconf(_SC_PAGESIZE)` has no preconditions and reads a process constant.
            #[allow(unsafe_code)]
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

#[cfg(target_os = "linux")]
fn clock_time_ns(clock_id: libc::clockid_t) -> Option<u64> {
    let mut ts = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    // SAFETY: `ts` is a valid stack-allocated `timespec` written by the kernel
    // for the process/thread CPU-time clock constants passed here.
    #[allow(unsafe_code)]
    let rc = unsafe { libc::clock_gettime(clock_id, &raw mut ts) };
    if rc != 0 {
        return None;
    }
    let secs = u64::try_from(ts.tv_sec).ok()?;
    let nsecs = u64::try_from(ts.tv_nsec).ok()?;
    Some(secs.saturating_mul(1_000_000_000).saturating_add(nsecs))
}

#[cfg(target_os = "linux")]
fn read_non_trimmer_cpu_units() -> Option<u64> {
    let proc_ns = clock_time_ns(libc::CLOCK_PROCESS_CPUTIME_ID)?;
    let trimmer_ns = clock_time_ns(libc::CLOCK_THREAD_CPUTIME_ID).unwrap_or(0);
    // 3.0 ms resolution ignores idle epoll/timer jitter while capturing active bursts.
    Some(proc_ns.saturating_sub(trimmer_ns) / 3_000_000)
}

#[cfg(target_os = "linux")]
fn read_process_memory_pages() -> Option<(u64, u64)> {
    use std::io::Read as _;
    let mut file = std::fs::File::open("/proc/self/statm").ok()?;
    let mut buf = [0_u8; 128];
    let len = file.read(&mut buf).ok()?;
    let text = std::str::from_utf8(&buf[..len]).ok()?;
    // Fields: 0=size, 1=resident, 2=shared (resident file-backed pages).
    let mut fields = text.split_ascii_whitespace();
    let _size = fields.next()?;
    let resident = fields.next()?.parse::<u64>().ok()?;
    let file_pages = fields.next()?.parse::<u64>().ok()?;
    Some((resident, file_pages))
}

/// Trims unused glibc allocator arenas and releases clean, non-RELRO read-only
/// file-backed pages of `/proc/self/exe` from this process's page tables.
#[cfg(target_os = "linux")]
pub(super) fn release_cold_startup_memory() {
    rsi_agent_store_sqlite::trim_idle_caches();
    if let Some(profile) = cached_exe_vma_profile()
        && let Ok(file) = std::fs::File::open("/proc/self/smaps")
    {
        let reader = std::io::BufReader::with_capacity(8192, file);
        let vmas = select_clean_exe_vmas_from_reader(
            reader,
            profile.dev,
            profile.ino,
            &profile.forbidden,
        );
        for vma in vmas {
            // SAFETY: Every selected VMA is a current `/proc/self/smaps` mapping of
            // `/proc/self/exe` with private non-writable permissions (`r--p`/`r-xp`),
            // zero anonymous/private-dirty/swap pages in the kernel page tables, and
            // file offsets disjoint from all writable `PT_LOAD` and `PT_GNU_RELRO`
            // segments. `MADV_DONTNEED` on clean file-backed read-only mappings only
            // drops page-table entries so cold startup code/rodata pages repopulate on
            // demand from the OS page cache with identical bytes.
            #[allow(unsafe_code)]
            unsafe {
                let _ = libc::madvise(
                    vma.start as *mut libc::c_void,
                    vma.len,
                    libc::MADV_DONTNEED,
                );
            }
        }
    }
    // SAFETY: `malloc_trim(0)` asks glibc's allocator to release free top-of-heap
    // and arena pages (including temporary `smaps` reader buffers) back to the OS
    // without invalidating any live allocation.
    #[allow(unsafe_code)]
    unsafe {
        let _ = libc::malloc_trim(0);
    }
}

#[cfg(target_os = "linux")]
pub(super) fn schedule_post_startup_memory_trim() {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unmanaged_host_runs_the_selected_executable_in_place() {
        let temporary = tempfile::tempdir().unwrap();
        let source = temporary.path().join("rsi.exe");
        std::fs::write(&source, b"unmanaged runtime").unwrap();
        let (path, lease) = executable(Some(&source)).unwrap();
        assert_eq!(path.canonicalize().unwrap(), source.canonicalize().unwrap());
        assert!(lease.is_none());
        assert_eq!(std::fs::read_dir(temporary.path()).unwrap().count(), 1);
    }

    #[test]
    fn managed_runtime_stays_in_publication_and_pins_until_handoff() {
        let temp = tempfile::tempdir().unwrap();
        let bundle = temp.path().join("generations/00000000000000000001/bundle");
        std::fs::create_dir_all(bundle.join("nested")).unwrap();
        std::fs::write(bundle.join(".rsi-generation.lock"), b"").unwrap();
        let source = bundle.join("rsi.exe");
        std::fs::write(&source, b"managed executable").unwrap();
        assert!(executable(Some(&source)).is_err());
        std::fs::create_dir(temp.path().join("leases")).unwrap();
        let file = std::fs::File::create(temp.path().join("leases/00000000000000000001")).unwrap();
        let (path, lease) = executable(Some(&bundle.join("nested/../rsi.exe"))).unwrap();
        assert_eq!(path.canonicalize().unwrap(), source.canonicalize().unwrap());
        assert!(matches!(
            file.try_lock(),
            Err(std::fs::TryLockError::WouldBlock)
        ));
        drop(lease);
        file.try_lock().unwrap();
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn clean_exe_vma_selector_excludes_relro_and_dirty_or_anonymous_mappings() {
        let dev = libc::makedev(0x08, 0x20);
        let ino = 424_242;
        let forbidden = [FileRange {
            start: 0x0423_9000,
            end: 0x0453_a000,
        }];
        let smaps = "\
555555554000-555556dbd000 r--p 00000000 08:20 424242 /tmp/rsi
Size:              25000 kB
Private_Dirty:         0 kB
Anonymous:             0 kB
AnonHugePages:         0 kB
Swap:                  0 kB
555556dbd000-55555978f000 r-xp 01868000 08:20 424242 /tmp/rsi
Size:              42824 kB
Private_Dirty:         0 kB
Anonymous:             0 kB
AnonHugePages:         0 kB
Swap:                  0 kB
55555978f000-555559a8f000 r--p 04239000 08:20 424242 /tmp/rsi
Size:               3072 kB
Private_Dirty:         0 kB
Anonymous:             0 kB
555559a8f000-555559a98000 r--p 01000000 08:20 424242 /tmp/rsi
Size:                 36 kB
Private_Dirty:         4 kB
Anonymous:             4 kB
7ffff7c00000-7ffff7d80000 r-xp 00000000 08:20 999999 /lib/x86_64-linux-gnu/libc.so.6
Private_Dirty:         0 kB
Anonymous:             0 kB
";
        let selected = select_clean_exe_vmas(smaps, dev, ino, &forbidden);
        assert_eq!(selected.len(), 2);
        assert_eq!(selected[0].start, 0x5555_5555_4000);
        assert_eq!(selected[1].start, 0x5555_56db_d000);
    }
}
