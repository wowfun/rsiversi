//! Generic static composition host above `rsi-meta`.

#![deny(unsafe_code)]
#![warn(missing_docs)]
#![allow(clippy::missing_errors_doc)]

mod builder;
mod error;
mod host;

pub use builder::{HostBuilder, HostLimits};
pub use error::{HostError, Result};
#[cfg(not(target_family = "wasm"))]
pub use host::{DryEditPreparation, LeafPreparationFailure};
pub use host::{
    Host, HostProfileEditPreview, HostProfilePreview, HostProfilePreviewLeaf, RunningHost,
};
pub use rsi_host_paths::{HostPathError, HostPaths};
pub use rsi_meta_profile::{
    Profile, ProfileBootstrap, ProfileBundle, ProfileControl, ProfileControlContract, ProfileEntry,
    ProfileError, ProfileFileSource, ProfileFragment, ProfileGroup, ProfileHealth, ProfileInput,
    ProfileInstanceState, ProfileInstanceStatus, ProfileLimits, ProfileNode, ProfilePatch,
    ProfileProgram, ProfileSnapshot, ProfileStatus, ProfileStep, ProfileTargetStatus,
    ProfileUpdateHandle, ProfileUpdateTicket, ReloadOutcome, SnapshotNode, WatcherHealth,
};
