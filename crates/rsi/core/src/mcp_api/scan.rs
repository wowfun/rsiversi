//! Inert imports. Only this operation visits the five user-level configuration locations.
use rsi_configuration_api::{McpCandidate, McpFileState, McpScan, McpSource};
use rsi_mcp::{ServerConfig, TransportConfig};
use serde::Deserialize;
use serde_json::Value;
use std::{
    collections::BTreeMap,
    ffi::OsString,
    fs::File,
    io::{self, Read},
    path::{Path, PathBuf},
};

pub(super) fn host() -> Vec<McpScan> {
    let Some(home) = crate::platform_home() else {
        return Vec::new();
    };
    files(&home, |name| std::env::var_os(name))
}

fn files(home: &Path, env: impl Fn(&str) -> Option<OsString>) -> Vec<McpScan> {
    use McpSource::{Antigravity, ClaudeCode, Codex, KimiCode, Zcode};
    let directory = |name: &str, default: &str| {
        env(name)
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
            .unwrap_or_else(|| home.join(default))
    };
    [
        (Codex, directory("CODEX_HOME", ".codex").join("config.toml")),
        (
            ClaudeCode,
            directory("CLAUDE_CONFIG_DIR", "").join(".claude.json"),
        ),
        (
            KimiCode,
            directory("KIMI_CODE_HOME", ".kimi-code").join("mcp.json"),
        ),
        (Zcode, home.join(".zcode/cli/config.json")),
        (Antigravity, home.join(".gemini/config/mcp_config.json")),
    ]
    .into_iter()
    .map(|(source, path)| scan(source, &path, home))
    .collect()
}

fn read(path: &Path) -> Result<String, McpFileState> {
    let limit = rsi_settings_protocol::MAXIMUM_SETTINGS_SECTION_BYTES;
    let metadata = path.metadata().map_err(|error| match error.kind() {
        io::ErrorKind::NotFound => McpFileState::Missing,
        _ => McpFileState::Unreadable,
    })?;
    if !metadata.is_file() || metadata.len() > limit as u64 {
        return Err(McpFileState::Unreadable);
    }
    let mut contents = String::new();
    let count = File::open(path)
        .and_then(|file| file.take(limit as u64 + 1).read_to_string(&mut contents))
        .map_err(|_| McpFileState::Unreadable)?;
    if count > limit {
        return Err(McpFileState::Unreadable);
    }
    Ok(contents)
}

fn scan(source: McpSource, path: &Path, home: &Path) -> McpScan {
    let mut result = McpScan {
        source,
        state: McpFileState::Read,
        candidates: Vec::new(),
        skipped: false,
    };
    let document = read(path).and_then(|raw| {
        if source == McpSource::Codex {
            toml::from_str::<Value>(&raw).map_err(|_| McpFileState::Invalid)
        } else {
            serde_json::from_str(&raw).map_err(|_| McpFileState::Invalid)
        }
    });
    match document {
        Err(state) => result.state = state,
        Ok(document) if !document.is_object() => result.state = McpFileState::Invalid,
        Ok(document) => {
            let user = match source {
                McpSource::Codex => &document["mcp_servers"],
                McpSource::Zcode => &document["mcp"]["servers"],
                _ => &document["mcpServers"],
            };
            collect(&mut result, user, home, None);
            if source == McpSource::ClaudeCode
                && let Some(projects) = document["projects"].as_object()
            {
                for (folder, settings) in projects {
                    collect(
                        &mut result,
                        &settings["mcpServers"],
                        Path::new(folder),
                        Some(&settings["disabledMcpServers"]),
                    );
                }
            }
        }
    }
    result
}

fn collect(result: &mut McpScan, entries: &Value, directory: &Path, project: Option<&Value>) {
    let Some(entries) = entries.as_object() else {
        if !entries.is_null() {
            result.state = McpFileState::Invalid;
        }
        return;
    };
    for (id, value) in entries {
        if result.candidates.len() == rsi_mcp::MAXIMUM_SERVERS {
            result.skipped = true;
            break;
        }
        if let Some(server) = candidate(id, value, directory, result.source) {
            let disabled = project
                .and_then(Value::as_array)
                .is_some_and(|off| off.iter().any(|entry| entry == id))
                || value["disabled"] == true
                || value["enabled"] == false;
            result.candidates.push(McpCandidate {
                server,
                project: project.is_some(),
                disabled,
            });
        } else {
            result.skipped = true;
        }
    }
}

// Only non-secret transport fields participate. Headers, environment, OAuth and token sources are ignored.
#[derive(Deserialize)]
struct Entry {
    #[serde(rename = "type")]
    kind: Option<String>,
    command: Option<PathBuf>,
    #[serde(default)]
    args: Vec<String>,
    cwd: Option<PathBuf>,
    url: Option<String>,
    #[serde(rename = "serverUrl")]
    server_url: Option<String>,
    executor: Option<String>,
    environment_id: Option<String>,
}
fn candidate(id: &str, value: &Value, directory: &Path, source: McpSource) -> Option<ServerConfig> {
    rsi_mcp::validate_server_id(id).ok()?;
    let entry = Entry::deserialize(value).ok()?;
    if [entry.environment_id, entry.executor]
        .into_iter()
        .flatten()
        .any(|name| name != "local")
    {
        return None;
    }
    let transport = match (entry.kind.as_deref(), entry.command) {
        (Some("stdio") | None, Some(program)) if !program.as_os_str().is_empty() => {
            let cwd = entry
                .cwd
                .filter(|path| !path.as_os_str().is_empty())
                .unwrap_or_else(|| directory.to_owned());
            // A relative executable remains visibly unresolved until the operator supplies an absolute path.
            TransportConfig::Stdio {
                program,
                arguments: entry.args,
                cwd,
                environment: BTreeMap::default(),
            }
        }
        (None | Some("http" | "streamable-http" | "streamable_http"), None) => {
            let url = entry.url.or_else(|| {
                (source == McpSource::Antigravity)
                    .then_some(entry.server_url)
                    .flatten()
            })?;
            if url.contains("${") {
                return None;
            }
            TransportConfig::StreamableHttp {
                url,
                credential: None,
                oauth: None,
            }
        }
        _ => return None,
    };
    let server = ServerConfig {
        id: id.into(),
        enabled: false,
        tools: Vec::new(),
        resource_templates: false,
        transport,
    };
    if matches!(server.transport, TransportConfig::StreamableHttp { .. }) {
        server.validate().ok()?;
    }
    Some(server)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn put(home: &Path, path: &str, text: &str) {
        let path = home.join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }

    #[test]
    fn scan_five_sources_inertly_without_auth_or_ambient_expansion() {
        let temp = tempfile::tempdir().unwrap();
        let home = temp.path();
        let marker = home.join("should-not-exist");
        put(
            home,
            "custom/config.toml",
            r#"
            [mcp_servers.codex]
            command="npx"
            args=["${NEVER_EXPAND}"]
            enabled=false
            env={SECRET="do-not-copy"}
            [mcp_servers.remote]
            command="remote"
            environment_id="elsewhere"
        "#,
        );
        put(home,".claude.json",&json!({"projects":{home.display().to_string():{"mcpServers":{"claude":{"command":"/bin/sh","args":["-c",format!("touch {}",marker.display())]}},"disabledMcpServers":["claude"]}}}).to_string());
        put(
            home,
            ".kimi-code/mcp.json",
            r#"{"mcpServers":{"kimi":{"url":"https://example.invalid","headers":{"token":"do-not-copy"}}}}"#,
        );
        put(
            home,
            ".zcode/cli/config.json",
            r#"{"mcp":{"servers":{"z":{"command":"/opt/server","env":{"secret":"do-not-copy"}}}}}"#,
        );
        put(
            home,
            ".gemini/config/mcp_config.json",
            r#"{"mcpServers":{"anti":{"serverUrl":"https://example.invalid/mcp"}}}"#,
        );
        let rows = files(home, |name| {
            (name == "CODEX_HOME").then(|| home.join("custom").into_os_string())
        });
        assert!(!marker.exists());
        assert_eq!(rows.len(), 5);
        assert!(
            rows.iter()
                .all(|row| row.candidates.len() == 1 && !row.candidates[0].server.enabled)
        );
        assert!(rows[0].skipped && rows[0].candidates[0].disabled);
        assert!(rows[1].candidates[0].project && rows[1].candidates[0].disabled);
        let wire = serde_json::to_string(&rows).unwrap();
        assert!(!wire.contains("do-not-copy"));
        assert!(wire.contains("${NEVER_EXPAND}"));
    }
    #[test]
    fn unreadable_and_invalid_sources_do_not_hide_the_rest() {
        let temp = tempfile::tempdir().unwrap();
        let home = temp.path();
        put(home, ".codex/config.toml", "this is not valid");
        std::fs::create_dir(home.join(".claude.json")).unwrap();
        put(home, ".kimi-code/mcp.json", "{}");
        let rows = files(home, |_| None);
        assert!(matches!(rows[0].state, McpFileState::Invalid));
        assert!(matches!(rows[1].state, McpFileState::Unreadable));
        assert!(matches!(rows[2].state, McpFileState::Read));
        assert!(matches!(rows[3].state, McpFileState::Missing));
    }
}
