use super::{CREDENTIAL_OWNER, MAXIMUM_SERVERS, MAXIMUM_TOOLS, Result, digest, name};
use rsi_credentials_protocol::CredentialRef;
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::PathBuf,
};
/// Explicit settings; no servers are enabled by default.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
#[cfg_attr(any(test, feature = "schema"), derive(schemars::JsonSchema))]
pub struct McpConfig {
    /// Complete configured server set.
    #[serde(default)]
    pub servers: Vec<ServerConfig>,
}
/// One explicit connection identity and selected raw Tool names.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
#[cfg_attr(any(test, feature = "schema"), derive(schemars::JsonSchema))]
pub struct ServerConfig<T = TransportConfig> {
    /// Stable local namespace, independent of the server-reported name.
    pub id: String,
    /// Human configuration must explicitly opt in.
    #[serde(default)]
    pub enabled: bool,
    /// Exact raw Tool names; empty means expose no model Tools.
    #[serde(default)]
    pub tools: Vec<String>,
    /// Operator opt-in to this server's parameterized resource range.
    #[serde(default)]
    pub resource_templates: bool,
    /// Explicit transport and credential references.
    pub transport: T,
}
/// Operator-selected endpoints of a public OAuth client.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[cfg_attr(any(test, feature = "schema"), derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct OAuthClient {
    /// Browser authorization endpoint.
    pub authorization_endpoint: String,
    /// Endpoint accepting a PKCE authorization code.
    pub token_endpoint: String,
    /// Registered public client identity.
    pub client_id: String,
    /// Space-separated scope names, when requested.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scope: Option<String>,
}

impl OAuthClient {
    fn validate(&self) -> Result<()> {
        if !name(&self.client_id, 512)
            || self.scope.as_ref().is_some_and(|scope| !name(scope, 1024))
        {
            return Err("Invalid OAuth client or scope".into());
        }
        for endpoint in [&self.authorization_endpoint, &self.token_endpoint] {
            if endpoint.len() > 4096 {
                return Err("OAuth endpoint exceeds 4096 bytes".into());
            }
            let url = url::Url::parse(endpoint).map_err(|_| "Invalid OAuth endpoint")?;
            let local = match url.host() {
                Some(url::Host::Ipv4(ip)) => ip.is_loopback(),
                Some(url::Host::Ipv6(ip)) => ip.is_loopback(),
                _ => false,
            };
            if !(url.scheme() == "https" || (local && url.scheme() == "http"))
                || !url.username().is_empty()
                || url.password().is_some()
                || url.query().is_some()
                || url.fragment().is_some()
            {
                return Err("OAuth requires HTTPS or loopback IP HTTP without credentials, query or fragment".into());
            }
        }
        Ok(())
    }
}
/// Non-secret configuration for an exact transport target.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
#[cfg_attr(any(test, feature = "schema"), derive(schemars::JsonSchema))]
pub enum TransportConfig {
    /// MCP Streamable HTTP with per-request credential resolution.
    StreamableHttp {
        /// Absolute HTTP/S URL without user information or fragments.
        url: String,
        /// Optional owner-local bearer token reference.
        #[serde(default)]
        credential: Option<CredentialRef>,
        /// Public browser authorization configuration for this credential.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        oauth: Option<Box<OAuthClient>>,
    },
    /// Local-only managed stdio process. No ambient executable search or environment.
    Stdio {
        /// Absolute executable.
        program: PathBuf,
        /// Explicit argv, excluding `argv[0]`.
        #[serde(default)]
        arguments: Vec<String>,
        /// Absolute working directory.
        cwd: PathBuf,
        /// Complete explicit child environment.
        #[serde(default)]
        environment: BTreeMap<String, EnvironmentValue>,
    },
    /// Explicit target process; configuration grants do not imply execution authority.
    SshStdio(SshStdio),
}
/// Target-only server inputs used by SSH management and storage.
pub type SshServer = ServerConfig<SshStdio>;

/// Target program, arguments and environment with no local executable fallback.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[cfg_attr(any(test, feature = "schema"), derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct SshStdio {
    /// Exact target identity, never a hostname alias.
    pub target: rsi_execution::ExecutionTargetId,
    /// Absolute target executable or target-PATH basename.
    pub command: String,
    /// Explicit target argv.
    #[serde(default)]
    pub arguments: Vec<String>,
    /// Absolute target working directory.
    pub cwd: String,
    /// Explicit extra environment, with separately authorized secret references.
    #[serde(default)]
    pub environment: BTreeMap<String, EnvironmentValue>,
}
/// Explicit literal value or owner-local secret reference for child environment.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
#[cfg_attr(any(test, feature = "schema"), derive(schemars::JsonSchema))]
pub enum EnvironmentValue {
    /// Non-secret configuration text.
    Literal {
        /// Exact text.
        value: String,
    },
    /// Resolved only while connecting; never persisted as a value.
    Credential {
        /// Owner-local reference.
        reference: CredentialRef,
    },
}
fn credential(reference: &CredentialRef) -> Result<()> {
    if reference.owner().as_str() != CREDENTIAL_OWNER {
        return Err("MCP credentials must use the rsi.mcp owner".into());
    }
    Ok(())
}
impl McpConfig {
    /// Checks cardinalities and all target inputs before connecting.
    pub fn validate(&self) -> Result<()> {
        if self.servers.len() > MAXIMUM_SERVERS {
            return Err("MCP configuration exceeds 64 servers".into());
        }
        let mut ids = BTreeSet::new();
        let mut slots = BTreeMap::new();
        for server in &self.servers {
            server.validate()?;
            if !ids.insert(&server.id) {
                return Err("Duplicate MCP server identity".into());
            }
            if let TransportConfig::StreamableHttp {
                credential: Some(reference),
                oauth,
                ..
            } = &server.transport
                && let Some(dedicated) = slots.insert(reference.slot(), oauth.is_some())
                && (dedicated || oauth.is_some())
            {
                return Err("An OAuth connector needs its own credential slot".into());
            }
        }
        if rsi_agent_session_protocol::bounded_compact_json_len(
            self,
            rsi_agent_session_protocol::MAXIMUM_DOMAIN_STATE_BYTES,
        )
        .is_err()
        {
            return Err("MCP configuration exceeds 256 KiB".into());
        }
        Ok(())
    }
}
pub(super) fn valid_tool_names<T>(tools: &[T], key: impl Fn(&T) -> &str) -> bool {
    if tools.len() > MAXIMUM_TOOLS || tools.iter().any(|tool| !name(key(tool), 256)) {
        return false;
    }
    if tools.windows(2).all(|pair| key(&pair[0]) < key(&pair[1])) {
        return true;
    }
    // Discovery and configured selection both preserve the supplied order.
    let mut names: Vec<_> = tools.iter().map(key).collect();
    names.sort_unstable();
    !names.windows(2).any(|pair| pair[0] == pair[1])
}

impl<T> ServerConfig<T> {
    fn validate_selection(&self) -> Result<()> {
        super::validate_server_id(&self.id)?;
        if !valid_tool_names(&self.tools, String::as_str) {
            return Err("Invalid or duplicate MCP Tool selection".into());
        }
        Ok(())
    }
}

impl ServerConfig {
    /// Validates complete explicit target configuration without acquiring authority.
    pub fn validate(&self) -> Result<()> {
        self.validate_selection()?;
        match &self.transport {
            TransportConfig::StreamableHttp {
                url,
                credential: reference,
                oauth,
            } => {
                if let Some(client) = oauth {
                    if reference.is_none() {
                        return Err("OAuth requires an MCP credential reference".into());
                    }
                    client.validate()?;
                }
                if url.len() > 4096 {
                    return Err("MCP endpoint exceeds 4096 bytes".into());
                }
                let parsed = url::Url::parse(url).map_err(|_| "Invalid MCP endpoint")?;
                if !matches!(parsed.scheme(), "http" | "https")
                    || parsed.host_str().is_none()
                    || !parsed.username().is_empty()
                    || parsed.password().is_some()
                    || parsed.fragment().is_some()
                {
                    return Err(
                        "MCP endpoint must be HTTP/S without user information or a fragment".into(),
                    );
                }
                if let Some(reference) = reference {
                    credential(reference)?;
                    let loopback = match parsed.host() {
                        Some(url::Host::Domain("localhost")) => true,
                        Some(url::Host::Ipv4(ip)) => ip.is_loopback(),
                        Some(url::Host::Ipv6(ip)) => ip.is_loopback(),
                        _ => false,
                    };
                    if parsed.scheme() != "https" && !loopback {
                        return Err(
                            "Credentialed MCP endpoints require HTTPS outside loopback".into()
                        );
                    }
                }
            }
            TransportConfig::Stdio {
                program,
                arguments,
                cwd,
                environment,
            } => {
                if !program.is_absolute()
                    || !cwd.is_absolute()
                    || program.as_os_str().len() > 4096
                    || cwd.as_os_str().len() > 4096
                    || program.as_os_str().as_encoded_bytes().contains(&0)
                    || cwd.as_os_str().as_encoded_bytes().contains(&0)
                {
                    return Err("MCP stdio requires absolute bounded program and cwd".into());
                }
                validate_process_inputs(arguments, environment)?;
            }
            TransportConfig::SshStdio(transport) => transport.validate()?,
        }
        Ok(())
    }
    /// Non-secret exact target/selection identity; credential values are excluded.
    pub fn target_sha256(&self) -> String {
        digest(self)
    }
}

impl SshStdio {
    fn validate(&self) -> Result<()> {
        let Self {
            target,
            command,
            arguments,
            cwd,
            environment,
        } = self;
        rsi_execution::ExecutionCoordinates::new(
            rsi_execution::ExecutionLocation::Ssh {
                target: target.clone(),
            },
            cwd,
        )
        .map_err(|_| "Invalid MCP target working directory")?;
        validate_process_inputs(arguments, environment)?;
        rsi_execution::TargetProgram {
            command: command.clone(),
            environment: environment
                .iter()
                .map(|(key, value)| {
                    (
                        key.clone(),
                        match value {
                            EnvironmentValue::Literal { value } => value.clone(),
                            EnvironmentValue::Credential { .. } => String::new(),
                        },
                    )
                })
                .collect(),
        }
        .validate()
        .map_err(|_| "Invalid MCP target program policy")?;
        Ok(())
    }
}

impl SshServer {
    /// Checks an individual target configuration before authorization.
    pub fn validate_ssh(&self) -> Result<()> {
        self.validate_selection()?;
        self.transport.validate()
    }

    /// Exact references which the product must authorize before target export.
    pub fn ssh_credentials(&self) -> BTreeSet<CredentialRef> {
        self.transport
            .environment
            .values()
            .filter_map(|value| match value {
                EnvironmentValue::Credential { reference } => Some(reference.clone()),
                EnvironmentValue::Literal { .. } => None,
            })
            .collect()
    }
}

impl From<SshServer> for ServerConfig {
    fn from(server: SshServer) -> Self {
        Self {
            id: server.id,
            enabled: server.enabled,
            tools: server.tools,
            resource_templates: server.resource_templates,
            transport: TransportConfig::SshStdio(server.transport),
        }
    }
}

fn validate_process_inputs(
    arguments: &[String],
    environment: &BTreeMap<String, EnvironmentValue>,
) -> Result<()> {
    if arguments.len() > 256
        || arguments.iter().any(|value| value.contains('\0'))
        || arguments.iter().map(String::len).sum::<usize>() > 65536
        || environment.len() > 64
    {
        return Err("MCP stdio arguments or environment exceed limits".into());
    }
    let mut bytes = 0;
    for (key, value) in environment {
        if key.is_empty() || key.len() > 256 || key.contains(['=', '\0']) {
            return Err("Invalid MCP environment name".into());
        }
        match value {
            EnvironmentValue::Literal { value } => {
                if value.contains('\0') {
                    return Err("Invalid MCP environment value".into());
                }
                bytes += value.len();
            }
            EnvironmentValue::Credential { reference } => credential(reference)?,
        }
        if bytes > 65536 {
            return Err("MCP literal environment exceeds 64 KiB".into());
        }
    }
    Ok(())
}
