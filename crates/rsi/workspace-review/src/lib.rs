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

/// Static product review codec. Registration contains no Session or workspace authority.
pub fn domains() -> &'static [rsi_agent_composition_protocol::DomainRegistration] {
    static DOMAINS: std::sync::LazyLock<[rsi_agent_composition_protocol::DomainRegistration; 1]> =
        std::sync::LazyLock::new(|| [journal::definition().registration()]);
    &*DOMAINS
}

pub use plugin::{WorkspaceReviewApiFactory, WorkspaceReviewContract, WorkspaceReviewFactory};

#[cfg(all(test, any(target_os = "linux", windows)))]
mod test_support;
#[cfg(test)]
mod tests;
