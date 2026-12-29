use std::fs::File;
use std::io::{self, BufRead, BufReader, Read};
use std::ops::Range;
use std::os::unix::fs::MetadataExt;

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

fn image_pages(
    mut reader: impl BufRead,
    dev: u64,
    ino: u64,
    prefix: usize,
) -> io::Result<Vec<Range<usize>>> {
    let mut pages = Vec::new();
    let mut line = String::new();
    let mut candidate = None;
    let mut file_backed = 0;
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
            file_backed = 0;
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
            // Private_Dirty includes dirty file cache after installation. A
            // private write replaces the file page with an anonymous copy.
            Some("Anonymous:") if fields.next() == Some("0") => file_backed |= 1,
            Some("AnonHugePages:") if fields.next() == Some("0") => file_backed |= 2,
            Some("Swap:") if fields.next() == Some("0") => file_backed |= 4,
            _ => continue,
        }
        if file_backed == 7 && page_size > 0 {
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
    for pages in image_pages(maps, metadata.dev(), metadata.ino(), prefix)? {
        // SAFETY: These whole pages belong to the running ELF image and
        // precede every writable or RELRO segment. The private, read-only
        // mapping has no anonymous or swapped pages, so no private writes
        // can be lost. Linux faults the same executable bytes back in.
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

/// Reclaim cold pages from the calling process after Linux application startup.
/// Runs synchronously at the caller's idle boundary. Failure to establish
/// the executable's file-backed ranges leaves its mappings untouched.
pub fn release_startup_memory() {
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
            image_pages(smaps.as_bytes(), libc::makedev(8, 32), 424_242, prefix).unwrap()
        };
        let selected = pages(record);
        assert_eq!(selected.len(), 1);
        assert_eq!(selected[0], 0x10000..0x16000);
        // An executable copied just before launch may still need writeback.
        let fresh = record.replace("Private_Dirty: 0", "Private_Dirty: 32");
        assert_eq!(pages(&fresh), selected);
        assert!(pages(&fresh.replace("Anonymous: 0", "Anonymous: 4")).is_empty());
        for (from, to) in [
            ("r-xp", "rw-p"),
            ("424242", "424243"),
            ("08:20", "08:21"),
            ("00001000", "00007000"),
            ("Anonymous: 0", "Anonymous: 4"),
            ("Anonymous: 0 kB", ""),
            ("Swap: 0", "Swap: 4"),
            ("Swap: 0 kB", ""),
        ] {
            assert!(pages(&record.replace(from, to)).is_empty(), "{from}");
        }
    }
}
