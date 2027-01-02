//! Runtime-independent contracts shared by Meta composition modules.

#![deny(unsafe_code)]
#![warn(missing_docs)]

mod json;
pub use json::{
    JSON_ESCAPE_WIDTHS, JsonValueError, SortedJson, decode_unique_json, fixed_json_encoding,
    inspect_json, json_escaped_char_len, json_escaped_str_len, write_bounded_compact_json,
};

use serde::{Deserialize, Serialize};
use std::{fmt, sync::Arc};

/// Nominal marker for one process-local safe-Rust service contract.
///
/// Runtime matching uses the marker's Rust [`std::any::TypeId`], not `KEY`.
/// Hosts use `KEY` only as a stable Profile/catalog name and must reject a
/// conflicting registration before plugin execution.
pub trait LocalContract: 'static {
    /// Stable Host/Profile catalog name for this contract marker.
    const KEY: &'static str;

    /// Safe-Rust object shared directly between plugins in one process.
    type Service: ?Sized + Send + Sync + 'static;
}

/// Validated JSON-compatible configuration retained for one plugin instance.
pub type ConfigValue = serde_json::Value;

macro_rules! string_id {
    ($name:ident, $doc:literal) => {
        #[doc = $doc]
        #[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize, Deserialize)]
        #[serde(transparent)]
        pub struct $name(Arc<str>);

        impl $name {
            /// Creates an identity from its exact string representation.
            pub fn new(value: impl Into<Arc<str>>) -> Self {
                Self(value.into())
            }

            /// Returns the exact string representation.
            pub fn as_str(&self) -> &str {
                &self.0
            }
        }

        impl From<&str> for $name {
            fn from(value: &str) -> Self {
                Self::new(value)
            }
        }

        impl From<String> for $name {
            fn from(value: String) -> Self {
                Self::new(value)
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str(&self.0)
            }
        }

        impl AsRef<str> for $name {
            fn as_ref(&self) -> &str {
                self.as_str()
            }
        }
    };
}

string_id!(
    PluginId,
    "Stable identity of one Host-registered plugin implementation."
);
string_id!(
    InstanceId,
    "Stable identity of one Profile application of a plugin implementation."
);
string_id!(
    LocalContractKey,
    "Stable Profile key registered for one Rust Local contract type."
);
string_id!(
    LocalEventKey,
    "Stable Profile key registered for one Rust Local event type."
);

/// Immutable provenance of code selected before plugin execution.
#[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum FactoryIdentity {
    /// Process-linked implementation selected from one Host-local catalog.
    Linked {
        /// Stable catalog key.
        plugin: PluginId,
        /// Caller-defined build or implementation revision.
        revision: Arc<str>,
    },
    /// Explicit trusted native artifact selected and hashed by the Host.
    Native {
        /// Stable identity reported by validated ABI discovery.
        plugin: PluginId,
        /// Lowercase SHA-256 of the exact staged top-level artifact bytes.
        sha256: Arc<str>,
    },
}

impl FactoryIdentity {
    /// Creates provenance for process-linked code.
    pub fn linked(plugin: impl Into<PluginId>, revision: impl Into<Arc<str>>) -> Self {
        Self::Linked {
            plugin: plugin.into(),
            revision: revision.into(),
        }
    }

    /// Creates provenance for an explicitly resolved native artifact.
    pub fn native(plugin: impl Into<PluginId>, sha256: impl Into<Arc<str>>) -> Self {
        Self::Native {
            plugin: plugin.into(),
            sha256: sha256.into(),
        }
    }
}

impl fmt::Display for FactoryIdentity {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Linked { plugin, revision } => write!(formatter, "{plugin}@{revision}"),
            Self::Native { plugin, sha256 } => write!(formatter, "{plugin}@sha256:{sha256}"),
        }
    }
}

/// Static policy for applying a changed configuration to one factory.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UpdateMode {
    /// Profile may retire and recreate the instance in the running Runtime.
    Replayable,
    /// A changed configuration is valid only after process restart.
    RestartRequired,
}

#[cfg(test)]
mod tests {
    use super::{FactoryIdentity, InstanceId, PluginId};

    #[test]
    fn factory_copies_keep_the_selected_revision_and_digest() {
        for identity in [
            FactoryIdentity::linked("service", "build-123"),
            FactoryIdentity::native("service", "a".repeat(64)),
        ] {
            let copy = identity.clone();
            let text = |id: &FactoryIdentity| match id {
                FactoryIdentity::Linked { revision, .. } => revision.as_ptr(),
                FactoryIdentity::Native { sha256, .. } => sha256.as_ptr(),
            };
            assert_eq!(text(&identity), text(&copy));
            let json = serde_json::to_string(&copy).unwrap();
            assert_eq!(
                serde_json::from_str::<FactoryIdentity>(&json).unwrap(),
                identity
            );
        }
    }

    #[test]
    fn catalog_and_profile_identities_share_text_across_clones_and_stay_strings_on_the_wire() {
        let plugin = PluginId::from("service/测试");
        let instance = InstanceId::from(String::from("leaf-42"));
        let pair = (plugin, instance);
        let copy = pair.clone();
        assert!(std::ptr::eq(pair.0.as_str(), copy.0.as_str()));
        assert!(std::ptr::eq(pair.1.as_str(), copy.1.as_str()));
        let json = serde_json::to_string(&copy).unwrap();
        assert_eq!(json, r#"["service/测试","leaf-42"]"#);
        assert_eq!(
            serde_json::from_str::<(PluginId, InstanceId)>(&json).unwrap(),
            pair
        );
    }
}
