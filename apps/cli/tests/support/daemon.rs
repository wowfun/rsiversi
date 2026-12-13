use std::time::{Duration, Instant};

pub(super) fn stop_daemon(paths: &rsi_host::HostPaths) {
    let Ok(Some(owner)) = rsi_service_host::ServiceHostPaths::from_host_paths(paths)
        .and_then(|host| host.read_lifecycle_identity())
    else {
        return;
    };
    // A stopped fixture can leave stale metadata. Only the exact, live daemon
    // generation accepts force_stop. Let it release the isolated home before Drop.
    if owner.force_stop().is_ok() {
        let deadline = Instant::now() + Duration::from_secs(5);
        while owner.is_current().unwrap_or(false) && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
        }
    }
}
