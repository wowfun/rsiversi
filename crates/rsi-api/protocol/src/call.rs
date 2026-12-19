//! Shared operation identity and transport path codec.
use crate::{
    ApiError, OperationClass, OperationEffect, OperationId, OperationSpec, ProtocolDescriptor,
    Result,
};
use serde::{Deserialize, Serialize};
use std::fmt::Write as _;

/// API carrier revision, shared by paths, headers and connection negotiation.
macro_rules! wire_version {
    ($version:literal) => {
        /// API carrier revision.
        pub const API_WIRE_VERSION: u16 = $version;
        /// Canonical string spelling of [`API_WIRE_VERSION`] for zero-allocation header checks.
        pub const API_WIRE_VERSION_STR: &str = stringify!($version);
        /// Canonical API route prefix.
        pub const API_PATH_PREFIX: &str = concat!("/api/v", stringify!($version));
        /// Multiplexed WebSocket API route.
        pub const MUX_PATH: &str = concat!("/api/v", stringify!($version), "/mux");
        /// Streaming verbatim file attachment publication route.
        pub const MEDIA_PUBLISH_FILE_PATH: &str =
            concat!("/api/v", stringify!($version), "/media/publish-file");
        /// Browser session bootstrap route.
        pub const BROWSER_BOOTSTRAP_PATH: &str =
            concat!("/api/v", stringify!($version), "/browser-bootstrap");
        /// Owner-confirmed browser pairing exchange.
        pub const BROWSER_PAIRING_PATH: &str =
            concat!("/api/v", stringify!($version), "/browser-pairing");
        /// Explicit device login route.
        pub const LOGIN_PATH: &str = concat!("/api/v", stringify!($version), "/login");
        /// Explicit browser logout route.
        pub const LOGOUT_PATH: &str = concat!("/api/v", stringify!($version), "/logout");
    };
}
wire_version!(2);

/// Complete identity of an independently owned operation.
#[derive(Clone, Debug, Deserialize, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(deny_unknown_fields)]
pub struct OperationKey {
    /// Owning wire protocol.
    pub protocol: ProtocolDescriptor,
    /// Domain operation identity.
    pub id: OperationId,
}
impl OperationKey {
    /// Validates a decoded key at its owning transport or configuration boundary.
    pub fn validate(&self) -> Result<()> {
        rsi_counters::observe!(Verification);
        self.protocol.validate()
    }
}

/// Minimal call semantics required to classify cancellation and uncertain outcomes.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CallShape {
    /// Finite cancellable read.
    Read,
    /// Finite mutation retained by its execution owner.
    Mutation,
    /// Subscription with explicit termination.
    Stream,
}

/// Identity and shape supplied by a caller, without execution policy or authority.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct OperationCall {
    /// Complete operation identity.
    pub key: OperationKey,
    /// Expected finite or streaming behavior.
    pub shape: CallShape,
}
impl OperationSpec {
    /// Encodes this operation without allocating an intermediate call.
    pub fn to_path(&self) -> String {
        operation_path(&self.protocol, &self.id, self.shape())
    }
    /// Returns identity without copying independent execution policy.
    pub fn key(&self) -> OperationKey {
        OperationKey {
            protocol: self.protocol.clone(),
            id: self.id.clone(),
        }
    }
    /// Returns the shared request descriptor derived from local call semantics.
    pub fn call(&self) -> OperationCall {
        OperationCall {
            key: self.key(),
            shape: self.shape(),
        }
    }
    /// Returns call semantics without allocating an operation identity.
    pub fn shape(&self) -> CallShape {
        if self.class == OperationClass::Subscription {
            CallShape::Stream
        } else if self.effect == OperationEffect::Mutation {
            CallShape::Mutation
        } else {
            CallShape::Read
        }
    }
}
fn operation_path(protocol: &ProtocolDescriptor, id: &OperationId, shape: CallShape) -> String {
    let shape = match shape {
        CallShape::Read => "read",
        CallShape::Mutation => "mutation",
        CallShape::Stream => "stream",
    };
    // Six separators and at most ten u32 and five u16 decimal digits.
    let mut path = String::with_capacity(
        API_PATH_PREFIX.len()
            + protocol.name.len()
            + id.domain().len()
            + id.name().len()
            + shape.len()
            + 6
            + 10
            + 5,
    );
    write!(
        path,
        "{API_PATH_PREFIX}/{}/{}/{}/{}/{}/{shape}",
        protocol.name,
        protocol.version,
        id.domain(),
        id.name(),
        id.version()
    )
    .expect("writing to a String is infallible");
    path
}
impl OperationCall {
    /// Encodes the canonical path shared by all URL transports.
    pub fn to_path(&self) -> String {
        operation_path(&self.key.protocol, &self.key.id, self.shape)
    }
    /// Decodes canonical paths only, including bounded, validated identities.
    pub fn from_path(path: &str) -> Result<Self> {
        let invalid = || ApiError::Invalid("invalid operation path".into());
        rsi_counters::observe!(Budgets);
        if path.len() > 300 {
            return Err(invalid());
        }
        let suffix = path
            .strip_prefix(API_PATH_PREFIX)
            .and_then(|value| value.strip_prefix('/'))
            .ok_or_else(invalid)?;
        let mut parts = suffix.split('/');
        let protocol = ProtocolDescriptor {
            name: parts.next().ok_or_else(invalid)?.into(),
            version: parts.next().and_then(path_version).ok_or_else(invalid)?,
        };
        protocol.validate()?;
        let domain = parts.next().ok_or_else(invalid)?;
        let name = parts.next().ok_or_else(invalid)?;
        let version = parts.next().and_then(path_version).ok_or_else(invalid)?;
        let shape = match parts.next() {
            Some("read") => CallShape::Read,
            Some("mutation") => CallShape::Mutation,
            Some("stream") => CallShape::Stream,
            _ => return Err(invalid()),
        };
        if parts.next().is_some() {
            return Err(invalid());
        }
        Ok(Self {
            key: OperationKey {
                protocol,
                id: OperationId::new(domain, name, version)?,
            },
            shape,
        })
    }
}

fn path_version<T: std::str::FromStr>(segment: &str) -> Option<T> {
    match segment.as_bytes().first()? {
        b'1'..=b'9' => segment.parse().ok(),
        _ => None,
    }
}
