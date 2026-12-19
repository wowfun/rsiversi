//! Domain-owned Session API endpoints and shared application client.

#![deny(unsafe_code)]
#![warn(missing_docs)]
#![allow(clippy::missing_errors_doc)]

mod client;
mod client_stream;
mod plugin;
mod server;
mod server_stream;
mod surface;
mod target;
mod terminal_input;
mod wire;

pub use client::SessionClient;
pub use plugin::{SessionApiFactory, SessionClientFactory};
pub use server::SessionApi;
pub use target::SessionTargetClient;
/// Owned Session operation identities for per-feature capability discovery.
pub use wire::Operation;

/// Generated descriptor for admission before using this interface.
pub fn protocol_descriptor() -> rsi_api_protocol::ProtocolDescriptor {
    rsi_api_protocol::wire_contract!()
}
