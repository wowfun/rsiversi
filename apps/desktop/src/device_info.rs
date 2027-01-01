//! Local, user-requested diagnostics. No stable device identity or paths.

use std::fmt::Write as _;

pub(super) fn read() -> String {
    let mut details = format!(
        "platform={}; app_arch={}",
        std::env::consts::OS,
        std::env::consts::ARCH
    );
    #[cfg(target_os = "linux")]
    {
        if let Ok(release) = std::fs::read_to_string("/proc/sys/kernel/osrelease") {
            let _ = write!(details, "; os={}", release.trim());
        }
        if let Some(cpu) = field("/proc/cpuinfo", "model name") {
            let _ = write!(details, "; cpu={cpu}");
        }
        if let Some(kib) = field("/proc/meminfo", "MemTotal")
            .and_then(|v| v.split_whitespace().next()?.parse::<u64>().ok())
        {
            append_memory(&mut details, kib * 1024);
        }
    }
    #[cfg(windows)]
    windows_details(&mut details);
    details
}

#[cfg(any(windows, target_os = "linux"))]
fn append_memory(text: &mut String, bytes: u64) {
    let tenths = (bytes * 10 + (1 << 29)) >> 30;
    let _ = write!(text, "; memory_gib={}.{}", tenths / 10, tenths % 10);
}

#[cfg(target_os = "linux")]
fn field(path: &str, key: &str) -> Option<String> {
    use std::io::{BufRead as _, BufReader};
    let input = BufReader::new(std::fs::File::open(path).ok()?);
    input.lines().map_while(Result::ok).find_map(|line| {
        let (name, value) = line.split_once(':')?;
        (name.trim() == key).then(|| value.trim().to_owned())
    })
}

#[cfg(windows)]
#[allow(unsafe_code)]
fn windows_details(details: &mut String) {
    use windows::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
    let os = windows_version::OsVersion::current();
    let _ = write!(details, "; os={}.{}.{}", os.major, os.minor, os.build);
    if let Ok(cpu) = std::env::var("PROCESSOR_IDENTIFIER") {
        let _ = write!(details, "; cpu={cpu}");
    }
    let mut status = MEMORYSTATUSEX {
        dwLength: u32::try_from(size_of::<MEMORYSTATUSEX>())
            .expect("Windows memory status fits a DWORD"),
        ..Default::default()
    };
    // SAFETY: The initialized buffer advertises its ABI size and remains
    // exclusively borrowed for the synchronous Windows query.
    if unsafe { GlobalMemoryStatusEx(&raw mut status) }.is_ok() {
        append_memory(details, status.ullTotalPhys);
    }
}

#[test]
fn local_description_includes_the_runtime_platform() {
    let text = read();
    assert!(text.contains(std::env::consts::OS));
    assert!(text.contains(std::env::consts::ARCH));
    assert!(!text.contains('\n'));
    let parts = text.split("; ").collect::<Vec<_>>();
    assert!(parts[0].starts_with("platform="));
    assert!(parts[1].starts_with("app_arch="));
    assert!(parts.iter().all(|field| field.contains('=')));
}
