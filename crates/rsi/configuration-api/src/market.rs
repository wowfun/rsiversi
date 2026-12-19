//! Reviewed package selection on the native Web service.
use super::{
    OperationAccess, OperationClass, OperationEffect, OperationId, OperationSpec, RequestEncoding,
};
use rsi_settings_protocol::SettingsVersion;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// An explicit trust anchor shared by the launch document and Discover.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct LaunchRepository {
    /// Stable authority used by rollback protection.
    pub name: String,
    /// Repository root URL, checked by the downloader.
    pub url: String,
    /// Pinned Ed25519 public key, in lowercase hex.
    pub public_key: String,
}

/// Package market operations.
#[derive(Clone, Copy, Debug)]
pub enum Operation {
    /// Read the current selection without network access.
    Status,
    /// Authenticate an index and select its listing.
    Discover,
    /// Remove a saved authority without touching rollback receipts.
    ForgetSource,
    /// Resolve and pin the manifest closure before downloading any payloads.
    Review,
    /// Read the latest phase, optionally waiting for a transition.
    OperationStatus,
    /// Request cancellation before the store publication check.
    Cancel,
    /// Install a package and its exact dependency closure.
    Install,
    /// Remove a reviewed generation.
    Remove,
}
impl Operation {
    /// Declares the interface and admission lane.
    ///
    /// # Panics
    /// Panics if a static operation identifier is invalid.
    pub fn spec(self) -> OperationSpec {
        use OperationEffect::{Mutation, Read};
        let (name, version, effect, reply_kib) = match self {
            Self::Status => ("status", 2, Read, 256),
            Self::Discover => ("discover", 2, Mutation, 256),
            Self::ForgetSource => ("forget-source", 1, Mutation, 256),
            Self::Review => ("review", 1, Mutation, 32),
            Self::Install => ("install", 2, Mutation, 256),
            Self::OperationStatus => ("operation-status", 1, Read, 4),
            Self::Cancel => ("cancel", 1, Mutation, 4),
            Self::Remove => ("remove", 2, Mutation, 256),
        };
        OperationSpec {
            protocol: rsi_api_protocol::wire_contract!(),
            id: OperationId::new("package-market", name, version).expect("static market operation"),
            access: OperationAccess::Credential,
            class: OperationClass::Data,
            effect,
            encoding: RequestEncoding::Json,
            maximum_request_bytes: if matches!(self, Self::Install) {
                32 * 1024
            } else {
                4 * 1024
            },
            maximum_response_bytes: reply_kib * 1024,
        }
    }
}

/// No source or network authority is needed to read the selection.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Status {
    /// Last name shown on the previous page.
    pub after: Option<String>,
}

/// A package identity in a reviewed index or installation.
#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Package {
    /// Repository package name.
    pub name: String,
    /// Digest of the exact manifest.
    pub digest: String,
}

/// Open a repository and optionally save its verified coordinates under CAS.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Discover {
    /// Exact coordinates and trust anchor.
    pub source: LaunchRepository,
    /// Version of the source list when saving was requested.
    pub save_version: Option<SettingsVersion>,
}

/// Forget an explicitly saved source.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ForgetSource {
    /// Signed authority.
    pub source_id: String,
    /// Scope and revision of the reviewed source list.
    pub version: SettingsVersion,
}

/// Package for which the owner wants an exact review.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Review {
    /// Service-local listing revision.
    pub listing: String,
    /// Root name in that signed listing.
    pub name: String,
}

/// Complete review and the sole accepted install request.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Install {
    /// One-use identity allocated by the Service.
    pub operation_id: String,
    /// Signed repository authority.
    pub source_id: String,
    /// Root package.
    pub name: String,
    /// Verified root manifest.
    pub manifest_sha256: String,
    /// All transitive dependencies by exact name and manifest digest.
    pub dependency_closure_digests: BTreeMap<String, String>,
}

/// Dismiss one pending review or cancel its installation before publication.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Cancel {
    /// The identity from the review.
    pub operation_id: String,
}

/// A reconnectable read, independent of execution.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OperationStatus {
    /// The identity from the review.
    pub operation_id: String,
    /// When this live phase is still current, wait until it changes.
    pub wait_while: Option<Phase>,
}

/// Status at one publication boundary.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Phase {
    /// Fetching payloads or staging verified objects.
    Installing,
    /// Cancellation accepted and cleanup pending.
    Cancelling,
    /// Publication has won the cancellation race.
    Publishing,
    /// The selected generation was published.
    Installed,
    /// The store did not select the cancelled installation.
    Cancelled,
    /// The installation failed.
    Failed,
}

impl Phase {
    /// A later phase can still arrive.
    #[must_use]
    pub fn active(self) -> bool {
        matches!(self, Self::Installing | Self::Cancelling | Self::Publishing)
    }
}

/// Only the current or most recent installation is retained.
#[derive(Clone, Debug, Serialize)]
pub struct Installation {
    /// One-use review ID.
    pub operation_id: String,
    /// Original authority, independent of the displayed listing.
    pub source_id: String,
    /// Reviewed root package.
    pub name: String,
    /// Publication or cancellation state.
    pub phase: Phase,
    /// Terminal diagnostic for a failed installation.
    pub failure: Option<Failure>,
}

/// An authenticated offer and the selection it would replace.
#[derive(Debug, Serialize)]
pub struct Offer {
    /// Exact manifest offered.
    #[serde(flatten)]
    pub package: Package,
    /// Digest, if this name is already installed.
    pub selected: Option<String>,
}

/// Read-only presentation of authenticated entries for this platform.
#[derive(Debug, Serialize)]
pub struct Listing {
    /// Opaque identity of this discovery.
    pub id: String,
    /// Source and trust anchor.
    pub source: LaunchRepository,
    /// Compatible target selections, in name order.
    pub packages: Vec<Offer>,
}

/// A successful read or publication.
#[derive(Debug, Serialize)]
pub struct Selection {
    /// Packages currently selected for new launches.
    pub installed: Vec<Package>,
    /// More names follow on a subsequent status page.
    pub more: bool,
    /// The active, authenticated catalog, if any.
    pub listing: Option<Listing>,
    /// Launch default, independent of user-saved sources.
    pub default_source: Option<LaunchRepository>,
    /// User-saved sources, on the first page only.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub sources: Vec<LaunchRepository>,
    /// Source Settings scope and revision, on the first page only.
    pub sources_version: Option<SettingsVersion>,
    /// Service-local installation outcome or progress.
    pub operation: Option<Installation>,
}

/// Public failure categories without native file paths or transport diagnostics.
#[derive(Clone, Debug, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Failure {
    /// Invalid source, package, or request.
    Invalid,
    /// The transport or source was unavailable.
    Unavailable,
    /// Trust, integrity, freshness or rollback protection failed.
    Untrusted,
    /// The owner cancelled before publication.
    Cancelled,
    /// A newer source list was saved by another owner.
    SourcesChanged,
    /// The requested listing or review was superseded or expired.
    SourceChanged,
    /// The reviewed generation is no longer selected.
    SelectionChanged,
    /// Another package needs this generation.
    Required {
        /// Name of the dependent.
        consumer: String,
        /// Name of the required package.
        dependency: String,
    },
    /// The exact generation has a live lease.
    InUse,
    /// Another writer owns the store.
    Busy,
    /// Storage or package admission failed.
    Failed,
}
