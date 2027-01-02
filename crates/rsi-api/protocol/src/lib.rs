//! Runtime-independent API identities and retained buffer accounting.

#![deny(unsafe_code)]
#![warn(missing_docs)]
#![allow(clippy::missing_errors_doc)]

mod authentication;
pub mod browser_stream;
mod budget;
mod call;
mod client;
mod download;
pub use download::*;
mod identity;
mod json;
pub mod mux;
pub mod portable;
mod schema;
mod service;
mod stream;
mod upload;
pub use authentication::*;
pub use budget::{
    ByteAccumulator, ByteAdmission, ByteBudget, ByteReceiver, ByteReservation, RetainedBytes,
    RetainedGuards, measure_json,
};
pub use call::*;
pub use client::*;
pub use identity::{DeviceId, EndpointId, HostEpoch, LocalCompatibilityKey};
pub use json::{call_json, call_with_bytes, finite_handler, json_handler, parse_decimal_u64};
pub use schema::{ProtocolDescriptor, connection_protocol, parse_wire_contract_const};
pub use service::*;
pub use stream::{ApiStream, supervised_stream};
pub use upload::*;

use serde::{Deserialize, Serialize};
use thiserror::Error;

/// Maximum encoded bytes retained by one ordinary API budget.
pub const MAXIMUM_API_BYTES: usize = 64 * 1024 * 1024;

/// API foundation failure, independent of domain error taxonomies.
#[derive(Clone, Debug, Eq, PartialEq, Error)]
pub enum ApiError {
    /// No current registration has this operation identity.
    #[error("API operation is not registered")]
    UnknownOperation,
    /// This operation is draining admitted work before replacement.
    #[error("API operation is retiring")]
    OperationRetiring,
    /// The registered operation belongs to a different protocol revision.
    #[error("API operation protocol differs")]
    ProtocolMismatch,
    /// The caller and registered operation disagree about read, mutation or stream.
    #[error("API operation call shape differs")]
    CallShapeMismatch,
    /// Mutation execution may have happened, but its outcome cannot be established.
    #[error("API operation outcome is unknown; reconcile using its domain identity")]
    OutcomeUnknown,
    /// The presented device credential is absent, invalid or revoked.
    #[error("API authentication required")]
    Unauthorized,
    /// Internal implementation failure with a bounded transport diagnostic.
    #[error("API backend failed: {0}")]
    Backend(String),
    /// Domain-owned error JSON, kept under the response byte lease.
    #[error("domain operation failed")]
    Domain(RetainedBytes),
    /// Malformed or permanently out-of-bounds input.
    #[error("invalid API input: {0}")]
    Invalid(String),
    /// A bounded resource is temporarily full.
    #[error("API capacity is exhausted")]
    Capacity,
    /// The caller supplied a `HostEpoch` that does not match the running Host generation before admission.
    #[error("API Host epoch is stale")]
    EpochStale,
    /// The operation or service generation has retired.
    #[error("API service is shutting down")]
    ShuttingDown,
    /// Exact operation identity or version is unavailable.
    #[error("API operation is unavailable")]
    Unavailable,
}

impl ApiError {
    /// Classifies an infrastructure or response failure after possible dispatch.
    /// Callers supply the mutation/start fence and preserve definite remote rejections.
    #[must_use]
    pub fn after_dispatch(self, mutation: bool) -> Self {
        if mutation { Self::OutcomeUnknown } else { self }
    }
}

/// API foundation result.
pub type Result<T> = std::result::Result<T, ApiError>;

/// Exact domain-owned operation identity, independent of a transport address.
#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd, Hash, Serialize)]
#[serde(deny_unknown_fields)]
pub struct OperationId {
    domain: String,
    name: String,
    version: u16,
}

impl OperationId {
    /// Validates two bounded path-safe names and a positive domain version.
    pub fn new(domain: impl Into<String>, name: impl Into<String>, version: u16) -> Result<Self> {
        let domain = domain.into();
        let name = name.into();
        for value in [&domain, &name] {
            if value.is_empty()
                || value.len() > 64
                || !value.as_bytes()[0].is_ascii_lowercase()
                || !value.bytes().all(|byte| {
                    byte.is_ascii_lowercase()
                        || byte.is_ascii_digit()
                        || matches!(byte, b'.' | b'_' | b'-')
                })
            {
                return Err(ApiError::Invalid(
                    "operation names must be 1..=64 path-safe lowercase ASCII bytes".into(),
                ));
            }
        }
        if version == 0 {
            return Err(ApiError::Invalid(
                "operation version must be positive".into(),
            ));
        }
        Ok(Self {
            domain,
            name,
            version,
        })
    }
    /// Borrows the owning domain name.
    pub fn domain(&self) -> &str {
        &self.domain
    }
    /// Borrows the operation name within its domain.
    pub fn name(&self) -> &str {
        &self.name
    }
    /// Returns the exact domain contract version.
    pub const fn version(&self) -> u16 {
        self.version
    }
}

impl<'de> Deserialize<'de> for OperationId {
    fn deserialize<D: serde::Deserializer<'de>>(
        deserializer: D,
    ) -> std::result::Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Wire {
            domain: String,
            name: String,
            version: u16,
        }
        let wire = Wire::deserialize(deserializer)?;
        Self::new(wire.domain, wire.name, wire.version).map_err(serde::de::Error::custom)
    }
}

/// Independent server admission class selected by a registered operation.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OperationClass {
    /// Small lifecycle or interaction controls with reserved capacity.
    Control,
    /// Finite domain reads, uploads or mutations.
    Data,
    /// Long-lived reconnectable observation.
    Subscription,
}

impl OperationClass {
    /// Index into independently sized control, data and subscription pools.
    pub const fn lane(self) -> usize {
        match self {
            Self::Control => 0,
            Self::Data => 1,
            Self::Subscription => 2,
        }
    }
}

/// Work ownership selected by a registered operation, never by its caller.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OperationEffect {
    /// Work is released when its caller or stream goes away.
    Read,
    /// Admitted work survives cancellation of its response waiter.
    Mutation,
}
