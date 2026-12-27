//! Native authenticated HTTP transport for registered domain operations.

#![deny(unsafe_code)]
#![warn(missing_docs)]
#![allow(clippy::missing_errors_doc)]

mod access;
mod bootstrap;
pub use bootstrap::{
    BootstrapIdentity, BrowserBootstrap, BrowserBootstrapData, BrowserOwner, BrowserOwnerContract,
    BrowserSessionBootstrap, BrowserSessionBootstrapContract,
};
mod assets;
mod upstream;
pub use assets::{
    AssetOrigin, AssetType, DocumentPolicy, HttpAsset, HttpAssets, HttpAssetsContract,
    response as http_asset_response,
};
pub use upstream::{
    ApplicationBody, ApplicationCallback, ApplicationHandler, ApplicationRequestBody,
    ApplicationRequestContext, ApplicationRoutes, ApplicationUpstream, ApplicationWebSocket,
    BoundApplicationRoute, RESERVED_NATIVE_PREFIXES, VerifiedCaller, application_body_bytes,
    application_body_empty, application_body_stream, validate_authenticated_prefix,
};
mod bounded_io;
mod browser_description;
mod browser_stream;
#[cfg(any(unix, windows))]
mod local;
mod mux_stream;
mod streaming_download;
mod streaming_upload;
#[cfg(any(unix, windows))]
pub use local::LocalHttpService;
mod delivery;
mod diagnostics;
pub use diagnostics::{HttpDiagnostics, HttpDiagnosticsSnapshot};
mod error;
mod h2_tasks;
mod plugin;
mod policy;
mod server;
mod sse;
mod tls;
pub use plugin::{
    HttpFactory, HttpListener, HttpListenerContract, LocalBrowserHttpFactory, StaticHttpFactory,
};
pub use policy::{
    HttpConfig, LoopbackBrowserOrigin, LoopbackFrontend, TlsFiles, browser_cookie_name,
};
pub use server::{HttpServer, HttpServices};
