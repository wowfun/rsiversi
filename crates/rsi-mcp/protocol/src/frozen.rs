use crate::{McpError, ServerManifest, manifest, validate_manifest_catalog};
use rsi_agent_session_protocol::{DomainSnapshot, DomainStateValue, MAXIMUM_DOMAIN_STATE_BYTES};
use rsi_ai_protocol::{MAX_JSON_DEPTH, MAX_JSON_NODES};
use serde::Serialize;
use serde_json::ser::{CompactFormatter, Formatter, Serializer};
use sha2::{Digest, Sha256};
use std::{
    io::{self, Write},
    sync::Arc,
};

/// An admitted server's immutable schema and measurements for this generation.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(transparent)]
pub struct FrozenServer {
    manifest: ServerManifest,
    #[serde(skip)]
    sha256: String,
    #[serde(skip)]
    bytes: usize,
    #[serde(skip)]
    nodes: usize,
}

impl FrozenServer {
    /// Validates metadata and measures the exact same bytes used for identity.
    pub fn new(manifest: ServerManifest) -> Result<Self, McpError> {
        manifest.validate().map_err(|_| McpError::Protocol)?;
        let mut sink = Fingerprint::default();
        // The server object is an element of the root's servers array.
        let mut nodes = 1;
        let structure = Structure {
            nodes: &mut nodes,
            depth: 2,
        };
        manifest
            .serialize(&mut Serializer::with_formatter(&mut sink, structure))
            .map_err(|_| McpError::Capacity)?;
        Ok(Self {
            manifest,
            sha256: format!("{:x}", sink.digest.finalize()),
            bytes: sink.bytes,
            nodes,
        })
    }

    /// Borrows the complete verified schema.
    pub fn manifest(&self) -> &ServerManifest {
        &self.manifest
    }

    /// Identity used to match a live server with its saved schema and target.
    pub fn sha256(&self) -> &str {
        &self.sha256
    }
}

impl std::ops::Deref for FrozenServer {
    type Target = ServerManifest;
    fn deref(&self) -> &ServerManifest {
        self.manifest()
    }
}

/// Borrowed complete catalog with the wire shape of [`crate::McpManifest`].
#[derive(Debug, Serialize)]
pub struct FrozenCatalog<'a> {
    servers: &'a [Arc<FrozenServer>],
}

impl<'a> FrozenCatalog<'a> {
    /// Checks cross-server rules and the envelope limits without encoding schemas again.
    pub fn new(servers: &'a [Arc<FrozenServer>]) -> Result<Self, McpError> {
        validate_manifest_catalog(servers.iter().map(|server| server.manifest()))
            .map_err(|_| McpError::Capacity)?;
        let mut bytes = br#"{"servers":[]}"#.len() + servers.len().saturating_sub(1);
        let mut nodes = 2;
        for server in servers {
            bytes += server.bytes;
            nodes += server.nodes;
        }
        if bytes > MAXIMUM_DOMAIN_STATE_BYTES || nodes > MAX_JSON_NODES {
            return Err(McpError::Capacity);
        }
        Ok(Self { servers })
    }

    /// Encodes this catalog for a fresh composition seed.
    pub fn snapshot(&self) -> Result<DomainSnapshot, McpError> {
        DomainStateValue::encode(self)
            .map(manifest::snapshot)
            .map_err(|_| McpError::Capacity)
    }
}

#[derive(Default)]
struct Fingerprint {
    bytes: usize,
    digest: Sha256,
}
impl Write for Fingerprint {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        if buf.len() > MAXIMUM_DOMAIN_STATE_BYTES - self.bytes {
            return Err(io::Error::other("MCP manifest exceeds Domain byte limit"));
        }
        self.bytes += buf.len();
        self.digest.update(buf);
        Ok(buf.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

// Each array element and object value is one node, irrespective of its
// scalar or container type. Keys are not nodes in the Domain JSON contract.
struct Structure<'a> {
    depth: usize,
    nodes: &'a mut usize,
}
impl Structure<'_> {
    fn enter(&mut self) -> io::Result<()> {
        self.depth += 1;
        *self.nodes += 1;
        if self.depth > MAX_JSON_DEPTH || *self.nodes > MAX_JSON_NODES {
            return Err(io::Error::other(
                "MCP manifest exceeds Domain structure limits",
            ));
        }
        Ok(())
    }
}
impl Formatter for Structure<'_> {
    fn begin_array_value<W: Write + ?Sized>(
        &mut self,
        writer: &mut W,
        first: bool,
    ) -> io::Result<()> {
        self.enter()?;
        CompactFormatter.begin_array_value(writer, first)
    }
    fn end_array_value<W: Write + ?Sized>(&mut self, _: &mut W) -> io::Result<()> {
        self.depth -= 1;
        Ok(())
    }
    fn begin_object_value<W: Write + ?Sized>(&mut self, writer: &mut W) -> io::Result<()> {
        self.enter()?;
        CompactFormatter.begin_object_value(writer)
    }
    fn end_object_value<W: Write + ?Sized>(&mut self, _: &mut W) -> io::Result<()> {
        self.depth -= 1;
        Ok(())
    }
}
