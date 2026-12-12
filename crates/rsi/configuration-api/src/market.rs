//! Reviewed package selection on the native Web service.
use super::{
    OperationAccess, OperationClass, OperationEffect, OperationId, OperationSpec, RequestEncoding,
};
use serde::{Deserialize, Serialize};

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
        let (name, effect) = match self {
            Self::Status => ("status", Read),
            Self::Discover => ("discover", Mutation),
            Self::Install => ("install", Mutation),
            Self::Remove => ("remove", Mutation),
        };
        OperationSpec {
            protocol: rsi_api_protocol::wire_contract!(),
            id: OperationId::new("package-market", name, 1).expect("static market operation"),
            access: OperationAccess::Credential,
            class: OperationClass::Data,
            effect,
            encoding: RequestEncoding::Json,
            maximum_request_bytes: 4 * 1024,
            maximum_response_bytes: 128 * 1024,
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

/// Explicit owner decision bound to the listing the owner saw.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Install {
    /// Service-local listing revision.
    pub listing: String,
    /// Root name in that signed listing.
    pub name: String,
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
    /// Configured source when the owner has not selected a listing.
    pub default_source: Option<LaunchRepository>,
}

/// Public failure categories without native file paths or transport diagnostics.
#[derive(Debug, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Failure {
    /// Invalid source, package, or request.
    Invalid,
    /// The transport or source was unavailable.
    Unavailable,
    /// Trust, integrity, freshness or rollback protection failed.
    Untrusted,
    /// A new discovery invalidated the reviewed listing.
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
