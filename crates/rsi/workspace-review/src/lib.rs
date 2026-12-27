//! Source-authorized execution interval review.
#![forbid(unsafe_code)]
#![warn(missing_docs)]
#![allow(clippy::missing_errors_doc)]
mod git;
mod journal;
mod owner;
mod plugin;
mod scratch_root;
mod targets;
pub use git::SOURCE_GIT_ENVIRONMENT;
pub use owner::WorkspaceReview;

/// Service-owned codec selected independently of the Session's Agent preset.
pub fn registration() -> rsi_agent_composition_protocol::DomainRegistration {
    journal::definition().registration()
}
pub use plugin::{WorkspaceReviewApiFactory, WorkspaceReviewContract, WorkspaceReviewFactory};

#[cfg(test)]
mod tests;
