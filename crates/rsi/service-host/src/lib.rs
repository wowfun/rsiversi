//! Native service ownership and local transport for the standard RSI product.

#![deny(unsafe_code)]
#![warn(missing_docs)]
#![allow(clippy::missing_errors_doc)]

mod approval;
mod changes;
mod deadline;
mod diagnostics;
mod identity;
#[cfg(any(unix, windows))]
mod lifecycle;
#[cfg(any(unix, windows))]
pub use lifecycle::{LifecycleControlContract, LifecycleFactory};
#[cfg(any(unix, windows))]
mod local_api;
mod owner_plugin;
mod questions;
#[cfg(target_os = "linux")]
mod startup_memory;
#[cfg(target_os = "linux")]
pub use startup_memory::release_startup_memory;

pub use approval::{ApprovalBroker, ApprovalBrokerContract, ApprovalBrokerFactory};
pub use diagnostics::{ServiceHostDiagnostics, ServiceHostDiagnosticsSnapshot};
pub use identity::ServiceIdentityFactory;
#[cfg(any(unix, windows))]
pub use local_api::{
    LocalApiFactory, LocalApiListener, LocalApiListenerContract, LocalApiServer,
    local_compatibility_key,
};
pub use owner_plugin::{ServiceOwnerContract, ServiceOwnerFactory};
pub use questions::{QuestionBroker, QuestionBrokerFactory};
pub use rsi_service_lifecycle::{
    HostOwnerLease, HostOwnerMetadata, HostOwnerMode, HostSignal, HostStartupLease,
    InstallationOrigin, SERVICE_HOST_DRAIN_TIMEOUT, SERVICE_HOST_PROTOCOL_EPOCH,
    SERVICE_HOST_STOP_TIMEOUT, ServiceHostError, ServiceHostPaths, cleanup_stopped_endpoints,
    installation_origin, owner_process_is_current, set_installation_origin_resolver, signal_owner,
    stop_gracefully,
};
#[cfg(any(unix, windows))]
pub use rsi_service_lifecycle::{
    LifecycleControl, LifecycleIdentity, LifecycleOperation, LifecycleOwner, LifecycleStatus,
    LocalClientStream, LocalServerStream, LocalServiceListener, connect_local_service,
    request_lifecycle, request_lifecycle_identity,
};
