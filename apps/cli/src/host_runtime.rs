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
pub(super) mod startup_memory {
    use std::fs::File;
    use std::io::{self, BufRead, BufReader, Read};
    use std::ops::Range;
    use std::os::unix::fs::MetadataExt;
    use std::sync::atomic::{AtomicBool, Ordering};

    // No data crosses threads through this flag. An idle blocking worker
    // can reclaim the startup working set as initial requests drain.
    static PENDING: AtomicBool = AtomicBool::new(false);

    pub(crate) fn published() {
        PENDING.store(true, Ordering::Relaxed);
    }

    pub(crate) fn cancel() {
        PENDING.store(false, Ordering::Relaxed);
    }

    fn claim(pending: &AtomicBool) -> bool {
        pending.load(Ordering::Relaxed) && pending.swap(false, Ordering::Relaxed)
    }

    // Only the immutable prefix of our ELF64 image can be reclaimed. A
    // read-only mapping can also be a RELRO segment modified by the loader.
    fn immutable_prefix(elf: &[u8]) -> Option<usize> {
        if !elf.starts_with(b"\x7fELF\x02\x01") {
            return None;
        }
        let start = usize::try_from(u64::from_le_bytes(elf.get(32..40)?.try_into().ok()?)).ok()?;
        let size = usize::from(u16::from_le_bytes(elf.get(54..56)?.try_into().ok()?));
        let count = usize::from(u16::from_le_bytes(elf.get(56..58)?.try_into().ok()?));
        if size < 56 {
            return None;
        }
        let table = elf.get(start..)?.get(..size.checked_mul(count)?)?;
        let mut end = u64::MAX;
        for entry in table.chunks_exact(size) {
            let kind = u32::from_le_bytes(entry[..4].try_into().ok()?);
            let flags = u32::from_le_bytes(entry[4..8].try_into().ok()?);
            if kind == libc::PT_GNU_RELRO || (kind == libc::PT_LOAD && flags & libc::PF_W != 0) {
                end = end.min(u64::from_le_bytes(entry[8..16].try_into().ok()?));
            }
        }
        if end == u64::MAX {
            return None;
        }
        usize::try_from(end).ok()
    }

    fn mapping(line: &str, dev: u64, ino: u64, prefix: usize) -> Option<Range<usize>> {
        let mut fields = line.split_ascii_whitespace();
        let (start, end) = fields.next()?.split_once('-')?;
        if !matches!(fields.next()?, "r--p" | "r-xp") {
            return None;
        }
        let offset = usize::from_str_radix(fields.next()?, 16).ok()?;
        let (major, minor) = fields.next()?.split_once(':')?;
        if fields.next()?.parse::<u64>().ok()? != ino
            || libc::makedev(
                u32::from_str_radix(major, 16).ok()?,
                u32::from_str_radix(minor, 16).ok()?,
            ) != dev
        {
            return None;
        }
        let start = usize::from_str_radix(start, 16).ok()?;
        let end = usize::from_str_radix(end, 16).ok()?;
        let bytes = end.checked_sub(start)?.min(prefix.checked_sub(offset)?);
        Some(start..start + bytes)
    }

    fn clean_pages(
        mut reader: impl BufRead,
        dev: u64,
        ino: u64,
        prefix: usize,
    ) -> io::Result<Vec<Range<usize>>> {
        let mut pages = Vec::new();
        let mut line = String::new();
        let mut candidate = None;
        let mut clean = 0;
        let mut page_size = 0;
        loop {
            line.clear();
            if reader.read_line(&mut line)? == 0 {
                return Ok(pages);
            }
            if line.as_bytes()[0].is_ascii_hexdigit() && line.contains('-') {
                candidate = mapping(&line, dev, ino, prefix);
                // The main image is contiguous. Stop at its first ineligible mapping.
                if candidate.is_none() && !pages.is_empty() {
                    return Ok(pages);
                }
                clean = 0;
                page_size = 0;
                continue;
            }
            let Some(range) = candidate.as_ref() else {
                continue;
            };
            let mut fields = line.split_ascii_whitespace();
            match fields.next() {
                Some("KernelPageSize:") => {
                    page_size = fields
                        .next()
                        .and_then(|s| s.parse::<usize>().ok())
                        .and_then(|n| n.checked_mul(1024))
                        .unwrap_or(0);
                }
                Some("Private_Dirty:") if fields.next() == Some("0") => clean |= 1,
                Some("Anonymous:") if fields.next() == Some("0") => clean |= 2,
                Some("AnonHugePages:") if fields.next() == Some("0") => clean |= 4,
                Some("Swap:") if fields.next() == Some("0") => clean |= 8,
                _ => continue,
            }
            if clean == 15 && page_size > 0 {
                let length = range.len() / page_size * page_size;
                if length > 0 {
                    pages.push(range.start..range.start + length);
                }
                candidate = None;
            }
        }
    }

    fn release_executable_pages() -> io::Result<()> {
        let mut exe = File::open("/proc/self/exe")?;
        let metadata = exe.metadata()?;
        let mut header = [0; 4096];
        let read = exe.read(&mut header)?;
        let Some(prefix) = immutable_prefix(&header[..read]) else {
            return Ok(());
        };
        let maps = BufReader::new(File::open("/proc/self/smaps")?);
        for pages in clean_pages(maps, metadata.dev(), metadata.ino(), prefix)? {
            // SAFETY: These whole pages belong to the running ELF image and
            // precede every writable or RELRO segment. Their private mapping
            // is read-only with no anonymous, swapped or dirty bytes. Linux
            // can discard the PTEs and repopulate identical bytes on demand.
            #[allow(unsafe_code)]
            unsafe {
                let _ = libc::madvise(
                    pages.start as *mut libc::c_void,
                    pages.len(),
                    libc::MADV_DONTNEED,
                );
            }
        }
        Ok(())
    }

    pub(crate) fn on_thread_stop() {
        if !claim(&PENDING) {
            return;
        }
        rsi_agent_store_sqlite::trim_idle_caches();
        let _ = release_executable_pages();
        // SAFETY: glibc releases only free arena pages. No live allocation
        // changes address and the function takes no application pointers.
        #[cfg(target_env = "gnu")]
        #[allow(unsafe_code)]
        unsafe {
            let _ = libc::malloc_trim(0);
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn one_worker_reclaims_each_published_generation() {
            let pending = AtomicBool::new(false);
            assert!(!claim(&pending));
            for _ in 0..2 {
                pending.store(true, Ordering::Relaxed);
                assert!(claim(&pending));
                assert!(!claim(&pending));
            }
        }

        #[test]
        fn loader_modified_and_partial_pages_are_never_discarded() {
            let mut elf = [0; 176];
            elf[..6].copy_from_slice(b"\x7fELF\x02\x01");
            elf[32] = 64;
            elf[54] = 56;
            elf[56] = 2;
            elf[64..68].copy_from_slice(&libc::PT_LOAD.to_le_bytes());
            elf[68..72].copy_from_slice(&libc::PF_W.to_le_bytes());
            elf[72..80].copy_from_slice(&0x8100_u64.to_le_bytes());
            elf[120..124].copy_from_slice(&libc::PT_GNU_RELRO.to_le_bytes());
            elf[128..136].copy_from_slice(&0x7010_u64.to_le_bytes());
            assert_eq!(immutable_prefix(&elf[..175]), None);
            let prefix = immutable_prefix(&elf).unwrap();
            assert_eq!(prefix, 0x7010);
            let record = "10000-18000 r-xp 00001000 08:20 424242 /tmp/rsi\nKernelPageSize: 4 kB\nPrivate_Dirty: 0 kB\nAnonymous: 0 kB\nAnonHugePages: 0 kB\nSwap: 0 kB\n";
            let pages = |smaps: &str| {
                clean_pages(smaps.as_bytes(), libc::makedev(8, 32), 424242, prefix).unwrap()
            };
            let selected = pages(record);
            assert_eq!(selected.len(), 1);
            assert_eq!(selected[0], 0x10000..0x16000);
            for (from, to) in [
                ("r-xp", "rw-p"),
                ("424242", "424243"),
                ("08:20", "08:21"),
                ("00001000", "00007000"),
                ("Anonymous: 0", "Anonymous: 4"),
                ("Private_Dirty: 0", "Private_Dirty: 4"),
                ("Swap: 0", "Swap: 4"),
                ("Swap: 0 kB", ""),
            ] {
                assert!(pages(&record.replace(from, to)).is_empty(), "{from}");
            }
        }
    }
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
}
