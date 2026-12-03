use super::{MAXIMUM_RESOURCES, MAXIMUM_SERVERS, MAXIMUM_TOOLS, Result, digest, name};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
/// Stable owning Agent Domain; codec identity is independent of connection epochs.
pub const MANIFEST_DOMAIN: &str = "rsi.mcp.manifest";
/// Frozen template discovery, resource reader and unambiguous tool-identity contract; older codecs are rejected.
pub const MANIFEST_CODEC_VERSION: u32 = 4;
/// Negotiated protocol revisions implemented by this integration.
pub const PROTOCOL_VERSIONS: &[&str] = &[
    LATEST_PROTOCOL_VERSION,
    "2025-11-25",
    "2025-06-18",
    "2025-03-26",
];
/// Current stable stateless protocol revision.
pub const LATEST_PROTOCOL_VERSION: &str = "2026-07-28";
/// Full Tool metadata retained exactly, including unknown descriptive extensions.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub struct McpTool {
    /// Original server name, never recovered by parsing its public name.
    pub name: String,
    /// Optional display title.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// External descriptive text.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// Complete original JSON schema.
    pub input_schema: Value,
    /// Complete optional structured-output schema.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output_schema: Option<Value>,
    /// Descriptive annotations, never authorization.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub annotations: Option<Value>,
    /// Additional protocol metadata preserved without execution semantics.
    #[serde(flatten)]
    pub extensions: BTreeMap<String, Value>,
}
/// One declared resource; reading does not treat its URI as an HTTP URL.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub struct McpResource {
    /// Exact server resource identity.
    pub uri: String,
    /// Human display name.
    pub name: String,
    /// Optional attributed description.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// Optional advertised content type.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mime_type: Option<String>,
    /// Remaining descriptive metadata.
    #[serde(flatten)]
    pub extensions: BTreeMap<String, Value>,
}
/// Complete recorded Tool plus explicit selection and deterministic public identity.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub struct FrozenTool {
    /// Original metadata and schema.
    pub definition: McpTool,
    /// Human-selected exposure in this generation.
    pub selected: bool,
    /// Stable bounded model-facing name.
    pub public_name: String,
}
/// Complete verified catalog for one exact configured target.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub struct ServerManifest {
    /// Configured local identity.
    pub id: String,
    /// Exact non-secret target and selection fingerprint.
    pub target_sha256: String,
    /// Negotiated supported version.
    pub protocol_version: String,
    /// Complete server identification metadata.
    pub server_info: Value,
    /// Complete negotiated server capabilities.
    pub capabilities: Value,
    /// Attributed external instructions, exposed by explicit resource reads.
    pub instructions: Option<String>,
    /// Full discovered Tool set, including explicit selection flags.
    pub tools: Vec<FrozenTool>,
    /// Full listed resource set.
    pub resources: Vec<McpResource>,
    /// Explicit opt-in discovery state and complete parameterized resources.
    pub templates: crate::TemplateCatalog,
}
/// One complete typed Domain value; never truncated or sharded.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub struct McpManifest {
    /// Sorted unique configured servers with verified catalogs.
    pub servers: Vec<ServerManifest>,
}
fn is_clean_mcp_segment(segment: &str, allow_trailing_underscore: bool) -> bool {
    !segment.is_empty()
        && segment
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
        && !segment.contains("__")
        && !segment.starts_with('_')
        && (allow_trailing_underscore || !segment.ends_with('_'))
}

/// Derives a pure, order-independent model-safe name: unambiguous `mcp__{server}__{tool}`
/// on the clean ASCII subset (`<= 64` bytes) and disjoint `mcp_h__{ascii_prefix}_{12hex}`
/// collision-resistant fallback otherwise.
pub fn public_tool_name(server: &str, tool: &str) -> String {
    if is_clean_mcp_segment(server, false)
        && is_clean_mcp_segment(tool, true)
        && 5usize
            .saturating_add(server.len())
            .saturating_add(2)
            .saturating_add(tool.len())
            <= 64
    {
        return format!("mcp__{server}__{tool}");
    }
    let mut out = String::with_capacity(64);
    out.push_str("mcp_h__");
    for ch in server
        .chars()
        .chain(std::iter::once('_'))
        .chain(tool.chars())
    {
        if out.len() >= 7 + 44 {
            break;
        }
        let mapped = if ch.is_ascii_lowercase() || ch.is_ascii_digit() || matches!(ch, '_' | '-') {
            ch
        } else if ch.is_ascii_uppercase() {
            ch.to_ascii_lowercase()
        } else {
            '_'
        };
        out.push(mapped);
    }
    out.push('_');
    out.push_str(&digest(&(server, tool))[..12]);
    debug_assert!(out.len() <= 64 && out.is_ascii());
    out
}
impl McpTool {
    /// Validates names and complete schema before registration.
    pub fn validate(&self) -> Result<()> {
        if !self.input_schema.is_object()
            || !name(&self.name, 256)
            || self.title.as_ref().is_some_and(|s| !name(s, 256))
            || self.description.as_ref().is_some_and(|s| s.len() > 4096)
            || self
                .output_schema
                .as_ref()
                .is_some_and(|schema| !schema.is_object())
            || self
                .annotations
                .as_ref()
                .is_some_and(|annotations| !annotations.is_object())
        {
            return Err("Invalid MCP Tool metadata".into());
        }
        rsi_tools_protocol::ToolDefinition::new(
            public_tool_name("validation", &self.name),
            self.description.clone().unwrap_or_default(),
            self.input_schema.clone(),
        )
        .map_err(|_| "Invalid MCP Tool input schema".to_owned())?;
        Ok(())
    }
}
impl ServerManifest {
    /// Checks complete metadata and deterministic Tool identities.
    pub fn validate(&self) -> Result<()> {
        if !name(&self.id, 64)
            || !self
                .id
                .bytes()
                .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, b'.' | b'_' | b'-'))
            || self.target_sha256.len() != 64
            || !self
                .target_sha256
                .bytes()
                .all(|ch| ch.is_ascii_digit() || (b'a'..=b'f').contains(&ch))
            || !PROTOCOL_VERSIONS.contains(&self.protocol_version.as_str())
            || !self.server_info.is_object()
            || !self.capabilities.is_object()
            || self
                .instructions
                .as_ref()
                .is_some_and(|value| value.len() > 32768)
            || self.tools.len() > MAXIMUM_TOOLS
            || (self.resources.len()
                + self.templates.entries().len()
                + usize::from(self.instructions.is_some()))
                > MAXIMUM_RESOURCES
        {
            return Err("Invalid MCP server manifest".into());
        }
        let mut tools = BTreeSet::new();
        for tool in &self.tools {
            tool.definition.validate()?;
            if !tools.insert(&tool.definition.name)
                || tool.public_name != public_tool_name(&self.id, &tool.definition.name)
            {
                return Err("Invalid MCP Tool identity".into());
            }
        }
        let mut resources = BTreeSet::new();
        self.templates.validate()?;
        for resource in &self.resources {
            if !name(&resource.uri, 4096)
                || !name(&resource.name, 256)
                || resource
                    .description
                    .as_ref()
                    .is_some_and(|v| v.len() > 4096)
                || resource.mime_type.as_ref().is_some_and(|v| !name(v, 128))
                || !resources.insert(&resource.uri)
            {
                return Err("Invalid MCP resource metadata".into());
            }
        }
        Ok(())
    }
    /// Complete verified content identity, independent of live epoch.
    pub fn sha256(&self) -> String {
        digest(self)
    }

    /// Validates arbitrary nested JSON depth/node bounds and streams exact compact
    /// JSON byte length plus SHA-256 in a single pass without allocating a buffer
    /// or reparsing into a disposable `serde_json::Value` (`S17`).
    pub fn measure_and_sha256(&self) -> Result<(usize, String)> {
        const MAX_JSON_DEPTH: usize = 64;
        const MAX_JSON_NODES: usize = 65_536;

        fn check_value(val: &Value, depth: usize, nodes: &mut usize) -> Result<()> {
            if depth > MAX_JSON_DEPTH {
                return Err("MCP manifest JSON nesting exceeds 64 levels".into());
            }
            *nodes = nodes.saturating_add(1);
            if *nodes > MAX_JSON_NODES {
                return Err("MCP manifest JSON node count exceeds 65536".into());
            }
            match val {
                Value::Array(items) => {
                    for item in items {
                        check_value(item, depth + 1, nodes)?;
                    }
                }
                Value::Object(map) => {
                    for item in map.values() {
                        check_value(item, depth + 1, nodes)?;
                    }
                }
                Value::Null | Value::Bool(_) | Value::Number(_) | Value::String(_) => {}
            }
            Ok(())
        }

        // Fixed outer ServerManifest object + scalar/array wrapper nodes:
        let mut nodes = 1usize
            .saturating_add(6 + usize::from(self.instructions.is_some()))
            .saturating_add(self.tools.len().saturating_mul(5))
            .saturating_add(self.resources.len().saturating_mul(3))
            .saturating_add(match &self.templates {
                crate::TemplateCatalog::Disabled | crate::TemplateCatalog::Unsupported => 2,
                crate::TemplateCatalog::Available { templates } => {
                    3usize.saturating_add(templates.len().saturating_mul(3))
                }
            });
        if nodes > MAX_JSON_NODES {
            return Err("MCP manifest JSON node count exceeds 65536".into());
        }
        check_value(&self.server_info, 1, &mut nodes)?;
        check_value(&self.capabilities, 1, &mut nodes)?;
        for tool in &self.tools {
            let def = &tool.definition;
            nodes = nodes
                .saturating_add(usize::from(def.title.is_some()))
                .saturating_add(usize::from(def.description.is_some()));
            if nodes > MAX_JSON_NODES {
                return Err("MCP manifest JSON node count exceeds 65536".into());
            }
            check_value(&def.input_schema, 3, &mut nodes)?;
            if let Some(out_schema) = &def.output_schema {
                check_value(out_schema, 3, &mut nodes)?;
            }
            if let Some(annotations) = &def.annotations {
                check_value(annotations, 3, &mut nodes)?;
            }
            for ext in def.extensions.values() {
                check_value(ext, 3, &mut nodes)?;
            }
        }
        for res in &self.resources {
            nodes = nodes
                .saturating_add(usize::from(res.description.is_some()))
                .saturating_add(usize::from(res.mime_type.is_some()));
            if nodes > MAX_JSON_NODES {
                return Err("MCP manifest JSON node count exceeds 65536".into());
            }
            for ext in res.extensions.values() {
                check_value(ext, 3, &mut nodes)?;
            }
        }
        for tpl in self.templates.entries() {
            nodes = nodes
                .saturating_add(usize::from(tpl.description.is_some()))
                .saturating_add(usize::from(tpl.mime_type.is_some()));
            if nodes > MAX_JSON_NODES {
                return Err("MCP manifest JSON node count exceeds 65536".into());
            }
            for ext in tpl.extensions.values() {
                check_value(ext, 4, &mut nodes)?;
            }
        }

        struct BoundedHashCounter {
            bytes: usize,
            hasher: sha2::Sha256,
        }
        impl std::io::Write for BoundedHashCounter {
            fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
                if buf.len()
                    > rsi_agent_session_protocol::MAXIMUM_DOMAIN_STATE_BYTES
                        .saturating_sub(self.bytes)
                {
                    return Err(std::io::Error::other(
                        "MCP server manifest exceeds 256 KiB domain limit",
                    ));
                }
                self.bytes += buf.len();
                use sha2::Digest as _;
                self.hasher.update(buf);
                Ok(buf.len())
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }

        let mut sink = BoundedHashCounter {
            bytes: 0,
            hasher: sha2::Sha256::new(),
        };
        serde_json::to_writer(&mut sink, self)
            .map_err(|_| "MCP server manifest exceeds 256 KiB domain limit".to_owned())?;
        use sha2::Digest as _;
        Ok((sink.bytes, format!("{:x}", sink.hasher.finalize())))
    }
}
/// Checks aggregate counts, strictly ascending server IDs and public-name uniqueness.
/// Each server's metadata/schema and the complete encoded byte limit must be
/// validated separately; this shared check does not clone or serialize schemas.
pub fn validate_manifest_catalog<'a>(
    servers: impl IntoIterator<Item = &'a ServerManifest>,
) -> Result<()> {
    let mut previous = None;
    let mut tools = 0usize;
    let mut selected = 0usize;
    let mut resources = 0usize;
    let mut public_names = BTreeSet::new();
    for (index, server) in servers.into_iter().enumerate() {
        tools = tools.saturating_add(server.tools.len());
        resources = resources
            .saturating_add(server.resources.len())
            .saturating_add(server.templates.entries().len())
            .saturating_add(usize::from(server.instructions.is_some()));
        if index >= MAXIMUM_SERVERS
            || previous.is_some_and(|id| id >= server.id.as_str())
            || tools > MAXIMUM_TOOLS
            || resources > MAXIMUM_RESOURCES
        {
            return Err("MCP manifest exceeds server, Tool or resource limits".into());
        }
        previous = Some(server.id.as_str());
        for tool in &server.tools {
            selected += usize::from(tool.selected);
            if !public_names.insert(&tool.public_name) {
                return Err("MCP public Tool identity collision".into());
            }
        }
        if selected + usize::from(resources > 0) > rsi_tools_protocol::MAXIMUM_REGISTERED_TOOLS {
            return Err(
                "Selected MCP Tools and resource reader exceed the shared Tool limit".into(),
            );
        }
    }
    Ok(())
}
impl McpManifest {
    /// Pure owner codec validation before Domain/Tool registration.
    pub fn validate(&self) -> Result<()> {
        self.validated_state().map(|_| ())
    }
    fn validated_state(&self) -> Result<rsi_agent_session_protocol::DomainStateValue> {
        validate_manifest_catalog(self.servers.iter())?;
        for server in &self.servers {
            server.validate()?;
        }
        rsi_agent_session_protocol::DomainStateValue::encode(self)
            .map_err(|_| "Complete MCP manifest exceeds the 256 KiB Domain limit".to_owned())
    }
    /// Produces the complete typed initial Domain value for pre-seal composition.
    #[expect(
        clippy::missing_panics_doc,
        reason = "Only fixed validated constants and infallible JSON flag serialization are unwrapped."
    )]
    pub fn snapshot(&self) -> Result<rsi_agent_session_protocol::DomainSnapshot> {
        let state = self.validated_state()?;
        Ok(rsi_agent_session_protocol::DomainSnapshot::new(
            rsi_agent_session_protocol::DomainIdentity::new(
                MANIFEST_DOMAIN,
                MANIFEST_CODEC_VERSION,
            )
            .expect("static MCP domain"),
            state,
        ))
    }
}

#[cfg(test)]
rsi_persistence_testkit::payload_contract!(
    persistence_mcp_manifest,
    McpManifest,
    MANIFEST_CODEC_VERSION,
    format!(
        "tests/fixtures/persistence/mcp_manifest-v{}.json",
        MANIFEST_CODEC_VERSION
    ),
    {
        let samples: Vec<McpManifest> = vec![
            McpManifest::default(),
            McpManifest {
                servers: vec![ServerManifest {
                    id: "fixture".into(),
                    target_sha256: "a".repeat(64),
                    protocol_version: LATEST_PROTOCOL_VERSION.into(),
                    server_info: serde_json::json!({"name":"fixture","version":"1"}),
                    capabilities: serde_json::json!({"tools":{},"resources":{}}),
                    instructions: Some("fixture 中🦀".into()),
                    tools: vec![FrozenTool {
                        definition: McpTool {
                            name: "lookup".into(),
                            title: Some("Lookup".into()),
                            description: None,
                            input_schema: serde_json::json!({"type":"object","properties":{"z":{"type":"integer"},"a":{"type":"string"}}}),
                            output_schema: Some(serde_json::json!({"type":"string"})),
                            annotations: Some(serde_json::json!({"readOnlyHint":true})),
                            extensions: [("x-fixture".into(), serde_json::json!({"z":1,"a":2}))]
                                .into(),
                        },
                        selected: true,
                        public_name: public_tool_name("fixture", "lookup"),
                    }],
                    resources: vec![McpResource {
                        uri: "fixture://document".into(),
                        name: "Document".into(),
                        description: Some("fixture".into()),
                        mime_type: Some("text/plain".into()),
                        extensions: BTreeMap::new(),
                    }],
                    templates: crate::TemplateCatalog::Available { templates: vec![] },
                }],
            },
        ];
        for sample in &samples {
            sample.validate().unwrap();
        }
        samples
    },
    |path: &std::path::Path, version: u32| {
        assert_eq!(version, 3);
        let fixture: serde_json::Value =
            serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
        let identity =
            rsi_agent_session_protocol::DomainIdentity::new(MANIFEST_DOMAIN, version).unwrap();
        assert_ne!(identity.version(), MANIFEST_CODEC_VERSION);
        let nonempty: McpManifest =
            serde_json::from_str(fixture["payload"]["samples"][1].as_str().unwrap()).unwrap();
        assert_eq!(nonempty.validate(), Err("Invalid MCP Tool identity".into()));
    }
);
