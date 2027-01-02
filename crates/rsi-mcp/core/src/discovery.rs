use crate::{
    FrozenCatalog, FrozenServer,
    error::{McpError, Result},
    transport::Connection,
};
use rsi_agent_session_protocol::{DomainStateValue, MAXIMUM_DOMAIN_STATE_BYTES};
use rsi_mcp_protocol::{
    FrozenTool, MAXIMUM_RESOURCES, MAXIMUM_TOOLS, McpTool, ServerConfig, ServerManifest,
    public_tool_name,
};
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use std::{collections::BTreeSet, sync::Arc};
async fn list<T: DeserializeOwned>(
    connection: &Connection,
    method: &str,
    field: &str,
    maximum: usize,
) -> Result<Vec<T>> {
    let mut items = Vec::new();
    let mut cursor = None;
    let mut seen = BTreeSet::new();
    let mut remaining = MAXIMUM_DOMAIN_STATE_BYTES;
    for _ in 0..16 {
        let response = connection
            .request(
                method,
                cursor.map_or_else(|| json!({}), |cursor| json!({"cursor":cursor})),
            )
            .await?;
        let size = DomainStateValue::validated_len(&response).map_err(|_| McpError::Capacity)?;
        remaining = remaining.checked_sub(size).ok_or(McpError::Capacity)?;
        let Value::Object(mut page) = response else {
            return Err(McpError::Protocol);
        };
        let Some(Value::Array(entries)) = page.remove(field) else {
            return Err(McpError::Protocol);
        };
        if entries.len() > maximum.saturating_sub(items.len()) {
            return Err(McpError::Capacity);
        }
        for entry in entries {
            items.push(serde_json::from_value(entry).map_err(|_| McpError::Protocol)?);
        }
        match page.remove("nextCursor") {
            None => return Ok(items),
            Some(Value::String(next))
                if !next.is_empty() && next.len() <= 4096 && seen.insert(next.clone()) =>
            {
                cursor = Some(next);
            }
            _ => return Err(McpError::Protocol),
        }
    }
    Err(McpError::Capacity)
}
pub(crate) async fn discover(
    connection: &Connection,
    config: &ServerConfig,
    legacy: bool,
    all_tools: bool,
) -> Result<Arc<FrozenServer>> {
    let (version, mut response) = connection.handshake(legacy).await?;
    let capabilities = response
        .get_mut("capabilities")
        .filter(|caps| caps.is_object())
        .map(Value::take)
        .ok_or(McpError::Protocol)?;
    let info = if connection.modern() {
        response
            .pointer_mut("/_meta/io.modelcontextprotocol~1serverInfo")
            .map_or_else(|| json!({}), Value::take)
    } else {
        response
            .get_mut("serverInfo")
            .map(Value::take)
            .ok_or(McpError::Protocol)?
    };
    if !info.is_object()
        || ["tools", "resources"].iter().any(|key| {
            capabilities
                .get(key)
                .is_some_and(|value| !value.is_object())
        })
    {
        return Err(McpError::Protocol);
    }
    let instructions = response
        .get_mut("instructions")
        .map(server_instructions)
        .transpose()?;
    drop(response);
    connection.subscribe(&capabilities).await?;
    let definitions: Vec<McpTool> = if capabilities.get("tools").is_some() {
        list(connection, "tools/list", "tools", MAXIMUM_TOOLS).await?
    } else {
        vec![]
    };
    connection.configure_tools(&definitions)?;
    let mut requested: BTreeSet<_> = config.tools.iter().map(String::as_str).collect();
    let tools = definitions
        .into_iter()
        .map(|definition| FrozenTool {
            selected: requested.remove(definition.name.as_str()) || all_tools,
            public_name: public_tool_name(&config.id, &definition.name),
            definition,
        })
        .collect();
    if !requested.is_empty() {
        return Err(McpError::NotFound);
    }
    let resources = if capabilities.get("resources").is_some() {
        list(connection, "resources/list", "resources", MAXIMUM_RESOURCES).await?
    } else {
        vec![]
    };
    let templates = if !config.resource_templates {
        rsi_mcp_protocol::TemplateCatalog::Disabled
    } else if capabilities.get("resources").is_none() {
        rsi_mcp_protocol::TemplateCatalog::Unsupported
    } else {
        match list(
            connection,
            "resources/templates/list",
            "resourceTemplates",
            MAXIMUM_RESOURCES,
        )
        .await
        {
            Ok(templates) => rsi_mcp_protocol::TemplateCatalog::Available { templates },
            Err(McpError::MethodNotFound) => rsi_mcp_protocol::TemplateCatalog::Unsupported,
            Err(error) => return Err(error),
        }
    };
    let manifest = ServerManifest {
        id: config.id.clone(),
        target_sha256: config.target_sha256(),
        protocol_version: version,
        server_info: info,
        capabilities,
        instructions,
        tools,
        resources,
        templates,
    };
    let manifest = Arc::new(FrozenServer::new(manifest)?);
    FrozenCatalog::new(std::slice::from_ref(&manifest))?;
    if !connection.valid() {
        return Err(McpError::Disconnected);
    }
    Ok(manifest)
}

fn server_instructions(value: &mut Value) -> Result<String> {
    use rsi_mcp_protocol::MAXIMUM_INSTRUCTION_BYTES as LIMIT;
    let Value::String(text) = value else {
        return Err(McpError::Protocol);
    };
    if text.len() <= LIMIT {
        return Ok(std::mem::take(text));
    }
    eprintln!("warning: truncating MCP server instructions to {LIMIT} bytes");
    let prefix = text[..text.floor_char_boundary(LIMIT - 3)].trim_end();
    Ok(format!("{prefix}..."))
}

#[test]
fn truncates_only_oversized_instruction_strings() {
    let prefix = "x".repeat(32763);
    assert_eq!(
        server_instructions(&mut json!(format!("{prefix} 界 xyz"))).unwrap(),
        format!("{prefix}...")
    );
    assert_eq!(
        server_instructions(&mut json!("x".repeat(32768)))
            .unwrap()
            .len(),
        32768
    );
    assert!(matches!(
        server_instructions(&mut json!(false)),
        Err(McpError::Protocol)
    ));
}
