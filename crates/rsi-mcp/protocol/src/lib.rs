//! Bounded MCP configuration and complete typed saved manifests.
#![deny(unsafe_code)]
#![warn(missing_docs)]
#![allow(clippy::missing_errors_doc)]
mod config;
mod frozen;
pub use frozen::{FrozenCatalog, FrozenServer};
mod headers;
mod manifest;
pub use headers::{
    HttpParameter, MAXIMUM_HTTP_PARAMETER_BYTES, encode_header_value, http_parameters,
};
mod status;
mod templates;
pub use config::*;
pub use manifest::*;
use sha2::{Digest, Sha256};
pub use status::*;
pub use templates::*;
/// MCP-owned Credentials address space.
pub const CREDENTIAL_OWNER: &str = "rsi.mcp";
/// Maximum enabled or disabled configured server identities.
pub const MAXIMUM_SERVERS: usize = 64;

/// Validates an exact server identity without interpreting it as an endpoint or program.
pub fn validate_server_id(id: &str) -> Result<()> {
    if id.is_empty()
        || id.len() > 64
        || !id
            .bytes()
            .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, b'.' | b'_' | b'-'))
    {
        return Err("Invalid MCP server identity".into());
    }
    Ok(())
}
/// Maximum complete RPC request or response frame before JSON materialization.
pub const MAXIMUM_FRAME_BYTES: usize = 16 * 1024 * 1024;
/// Complete discovery/manifest tool ceiling, also constrained by the shared registrar.
pub const MAXIMUM_TOOLS: usize = rsi_tools_protocol::MAXIMUM_REGISTERED_TOOLS;
/// Complete resource catalog ceiling.
pub const MAXIMUM_RESOURCES: usize = 4_096;
/// Integration-owned result; diagnostics contain no external transport text.
pub type Result<T> = std::result::Result<T, String>;
/// Hashes exact JSON number text and insertion order under repository policy
/// without allocating an intermediate JSON byte buffer.
///
/// # Panics
/// Panics if the supplied serializer rejects its value. MCP callers supply validated JSON data.
pub fn digest(value: &impl serde::Serialize) -> String {
    let mut hasher = Sha256::new();
    serde_json::to_writer(&mut hasher, value).expect("validated MCP value");
    format!("{:x}", hasher.finalize())
}
fn name(value: &str, maximum: usize) -> bool {
    !value.is_empty() && value.len() <= maximum && !value.chars().any(char::is_control)
}
