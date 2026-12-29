//! Authoritative native Host ownership records, leases, local endpoint naming, and Lifecycle v1 control.

#![deny(unsafe_code)]
#![warn(missing_docs)]
#![allow(clippy::missing_errors_doc)]

use std::time::Duration;

/// Maximum time graceful native listener shutdown waits for connection tasks.
pub const SERVICE_HOST_DRAIN_TIMEOUT: Duration = Duration::from_mins(1);

#[cfg(any(unix, windows))]
mod lifecycle;
#[cfg(any(unix, windows))]
pub use lifecycle::{
    LIFECYCLE_EXCHANGE_TIMEOUT, LifecycleControl, LifecycleIdentity, LifecycleOperation,
    LifecycleOwner, LifecycleStatus, request_lifecycle, request_lifecycle_identity,
    serve_lifecycle_connection,
};
#[cfg(any(unix, windows))]
mod local_stream;
#[cfg(any(unix, windows))]
pub use local_stream::{
    LocalClientStream, LocalServerStream, LocalServiceListener, connect_local_service,
};
mod owner;
pub use owner::{
    HostOwnerLease, HostOwnerMetadata, HostOwnerMode, HostSignal, HostStartupLease,
    InstallationOrigin, SERVICE_HOST_PROTOCOL_EPOCH, ServiceHostError, ServiceHostPaths,
    current_process_start_token, installation_origin, owner_process_is_current,
    set_installation_origin_resolver, signal_owner, validate_launch_key,
};
#[cfg(unix)]
mod socket;
#[cfg(unix)]
pub use socket::PublishedSocket;
mod stop;
pub use stop::{SERVICE_HOST_STOP_TIMEOUT, cleanup_stopped_endpoints, stop_gracefully};
