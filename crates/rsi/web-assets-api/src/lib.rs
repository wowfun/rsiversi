//! Authenticated complete renderer-generation leases, independent of DOM policy.
#![forbid(unsafe_code)]
#![warn(missing_docs)]
#![allow(clippy::missing_errors_doc)]

mod client;
pub use client::{AssetObservation, AssetsClient, ModuleGraphObservation};
#[cfg(not(target_family = "wasm"))]
mod server;
use rsi_api_protocol::{
    ApiError, OperationAccess, OperationClass, OperationEffect, OperationId, OperationSpec,
    RequestEncoding, Result,
};
pub use rsi_ui_protocol::{
    RendererCatalog, WebBootManifest, WebBootModuleEntry, WebModuleAbi, digest_valid,
};
use serde::{Deserialize, Serialize};
#[cfg(not(target_family = "wasm"))]
pub use server::WebAssetsApi;

/// One connection-local application ownership selection, never an authentication credential.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Observe {
    /// Fresh 128-bit lowercase hexadecimal nonce.
    pub application: String,
}
impl Observe {
    /// Checks the bounded application nonce.
    pub fn validate(&self) -> Result<()> {
        application(&self.application)
    }
}
/// Complete generation already retained by the observation owner.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Offer {
    /// Exact SHA-256 used in every renderer file URL.
    pub revision: String,
    /// Validated executable admission; absent for a static-only bundle.
    pub catalog: Option<RendererCatalog>,
}
impl Offer {
    /// Validates the closed wire metadata before any module resolution.
    pub fn validate(&self) -> Result<()> {
        if !digest_valid(&self.revision) {
            return Err(malformed());
        }
        if let Some(catalog) = &self.catalog {
            catalog.validate().map_err(|_| malformed())?;
        }
        Ok(())
    }
}
/// Settles exactly one outstanding offer after rendering or rollback has completed.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Commit {
    /// The observing application's nonce; origin comes from the trusted transport.
    pub application: String,
    /// Exact offered generation.
    pub revision: String,
    /// True only after successful DOM commit and disposal of the old renderer.
    pub accept: bool,
}
impl Commit {
    /// Checks request identities without granting ownership.
    pub fn validate(&self) -> Result<()> {
        application(&self.application)?;
        if !digest_valid(&self.revision) {
            return Err(malformed());
        }
        Ok(())
    }
}

/// Connection-local `WebModuleGraph` observation request for `/document/` tabs.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ObserveModules {
    /// Fresh 128-bit lowercase hexadecimal application nonce.
    pub application: String,
    /// Generation revision currently displayed in the tab, if already booted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub displayed_revision: Option<String>,
    /// Core workbench SHA-256 currently displayed in the tab, if already booted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub displayed_core_sha256: Option<String>,
}
impl ObserveModules {
    /// Checks the bounded application nonce and optional displayed digests.
    pub fn validate(&self) -> Result<()> {
        application(&self.application)?;
        if let Some(rev) = &self.displayed_revision
            && !digest_valid(rev)
        {
            return Err(malformed());
        }
        if let Some(core) = &self.displayed_core_sha256
            && !digest_valid(core)
        {
            return Err(malformed());
        }
        Ok(())
    }
}

/// Leased `WebModuleGraph` generation offered before any module or stylesheet fetch.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ModuleGraphOffer {
    /// Exact generation SHA-256 revision leased by `observe-modules/1` and acknowledged via `commit-modules/1`.
    pub revision: String,
    /// Exact SHA-256 of `trusted_inline_styles` and core workbench files.
    pub core_sha256: String,
    /// True when core workbench bytes/policy changed or `displayed_revision` was no longer retained.
    pub reload_required: bool,
    /// Validated boot manifest for `revision`.
    pub manifest: WebBootManifest,
}
impl ModuleGraphOffer {
    /// Validates closed wire metadata before client module resolution.
    pub fn validate(&self) -> Result<()> {
        if !digest_valid(&self.revision)
            || !digest_valid(&self.core_sha256)
            || self.manifest.revision != self.revision
            || self.manifest.core_sha256 != self.core_sha256
        {
            return Err(malformed());
        }
        self.manifest.validate().map_err(|_| malformed())
    }
}

/// Settles exactly one outstanding `ModuleGraphOffer` after DOM hot-swap or rollback.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CommitModules {
    /// Observing application's nonce; origin comes from the trusted transport.
    pub application: String,
    /// Exact offered generation revision.
    pub revision: String,
    /// True only after successful DOM mount/hot-swap; false after rollback.
    pub accept: bool,
}
impl CommitModules {
    /// Checks request identities without granting ownership.
    pub fn validate(&self) -> Result<()> {
        application(&self.application)?;
        if !digest_valid(&self.revision) {
            return Err(malformed());
        }
        Ok(())
    }
}

fn application(value: &str) -> Result<()> {
    if value.len() != 32
        || !value
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    {
        return Err(malformed());
    }
    Ok(())
}
fn malformed() -> ApiError {
    ApiError::Invalid("invalid Web asset lease message".into())
}
/// Exact policies negotiated by the typed client and native server.
pub fn operations() -> [OperationSpec; 4] {
    [
        operation(false, false),
        operation(true, false),
        operation(false, true),
        operation(true, true),
    ]
}
/// Maximum encoded JSON response size for `web-assets/observe-modules/1`,
/// accommodating a full `256 KiB` inner `WebBootManifest` plus the outer `ModuleGraphOffer` envelope.
pub const MAXIMUM_MODULE_OFFER_BYTES: usize = 512 * 1024;

pub(crate) fn operation(commit: bool, modules: bool) -> OperationSpec {
    let name = match (commit, modules) {
        (false, false) => "observe",
        (true, false) => "commit",
        (false, true) => "observe-modules",
        (true, true) => "commit-modules",
    };
    OperationSpec {
        protocol: rsi_api_protocol::wire_contract!(),
        id: OperationId::new("web-assets", name, 1).expect("constant operation"),
        access: OperationAccess::Authenticated,
        class: if commit {
            OperationClass::Control
        } else {
            OperationClass::Subscription
        },
        effect: if commit {
            OperationEffect::Mutation
        } else {
            OperationEffect::Read
        },
        encoding: RequestEncoding::Json,
        maximum_request_bytes: 1024,
        maximum_response_bytes: match (commit, modules) {
            (true, _) => 16,
            (false, false) => 256 * 1024,
            (false, true) => MAXIMUM_MODULE_OFFER_BYTES,
        },
    }
}

/// Generated descriptor for admission before using this interface.
pub fn protocol_descriptor() -> rsi_api_protocol::ProtocolDescriptor {
    rsi_api_protocol::wire_contract!()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maximum_boot_manifest_fits_the_module_offer_wire_limit() {
        let digest = "f".repeat(64);
        let mut offer = ModuleGraphOffer {
            revision: digest.clone(),
            core_sha256: digest.clone(),
            reload_required: false,
            manifest: WebBootManifest {
                revision: digest.clone(),
                core_sha256: digest.clone(),
                reload_required: false,
                trusted_inline_styles: false,
                desktop_bridge: protocol_descriptor(),
                modules: vec![WebBootModuleEntry {
                    id: "example".into(),
                    abi: WebModuleAbi::RsiEsmV1,
                    entry_url: format!("/document/modules/{digest}/example/main.js"),
                    entry_sha256: digest.clone(),
                    module_digest: digest,
                    style_urls: vec![],
                    config: Some(serde_json::Value::String(String::new())),
                }],
            },
        };
        let limit = rsi_ui_protocol::MAXIMUM_BOOT_MANIFEST_BYTES;
        let padding = limit - serde_json::to_vec(&offer.manifest).unwrap().len();
        offer.manifest.modules[0].config = Some("x".repeat(padding).into());
        offer.validate().unwrap();
        assert_eq!(serde_json::to_vec(&offer.manifest).unwrap().len(), limit);
        assert!(serde_json::to_vec(&offer).unwrap().len() <= MAXIMUM_MODULE_OFFER_BYTES);
        offer.manifest.modules[0].config = Some("x".repeat(padding + 1).into());
        assert!(offer.validate().is_err());
    }
}
