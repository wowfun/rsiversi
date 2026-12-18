//! Shared native ownership primitives; policy remains with each caller.
#![warn(missing_docs)]
#![allow(clippy::missing_errors_doc)]
#[cfg(windows)]
#[allow(unsafe_code)]
mod windows;
#[cfg(windows)]
pub use windows::Job;
#[cfg(windows)]
#[allow(unsafe_code)]
mod conpty;
#[cfg(windows)]
pub use conpty::{Console, ConsoleChild};
#[cfg(windows)]
#[allow(unsafe_code)]
mod identity;
#[cfg(windows)]
pub use identity::{ProcessHandle, ProcessIdentity, current_process_start_token, current_user_sid};
#[cfg(windows)]
#[allow(unsafe_code)]
mod inheritance;
#[cfg(windows)]
pub use inheritance::clear_standard_handle_inheritance;
#[cfg(windows)]
#[allow(unsafe_code)]
mod launch;
#[cfg(windows)]
#[allow(unsafe_code)]
mod pipes;
#[cfg(windows)]
pub use pipes::{PipeChild, PipeDirection, PipeSpawn, async_pipe};
#[cfg(windows)]
#[allow(unsafe_code)]
mod wait;
