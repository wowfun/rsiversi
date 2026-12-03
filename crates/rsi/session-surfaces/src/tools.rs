use crate::{SessionSurfaces, SessionSurfacesContract};
use async_trait::async_trait;
use rsi_agent_turn_protocol::AgentCallerAuthority;
use rsi_meta::{ActivationPlan, ConfigValue, MetaError, PluginFactory, PreparedActivation};
use rsi_session_surfaces_api::{MountSurfaceRequest, UnmountSurfaceRequest};
use rsi_tools_protocol::{
    ToolContent, ToolDefinition, ToolError, ToolExecution, ToolExecutor, ToolRegistrarContract,
    ToolRegistration, ToolResult, ToolRunPolicy, ToolScheduling,
};
use serde_json::{Value, json};
use std::{sync::Arc, time::Duration};

fn meta_err(e: impl std::fmt::Display) -> MetaError {
    MetaError::Activation(e.to_string())
}

/// Agent-scope factory registering `ui_mount` and `ui_unmount` against [`SessionSurfacesContract`].
#[derive(Clone, Copy, Debug, Default)]
pub struct SessionSurfaceToolsFactory;

#[async_trait]
impl PluginFactory for SessionSurfaceToolsFactory {
    fn prepare(&self, config: &ConfigValue) -> rsi_meta::Result<PreparedActivation> {
        if !config.is_null() {
            return Err(MetaError::InvalidInput(
                "SessionSurfaceToolsFactory configuration must be null".into(),
            ));
        }
        Ok(PreparedActivation::new(ConfigValue::Null).requiring_local::<ToolRegistrarContract>())
    }

    async fn activate(&self, plan: ActivationPlan) -> rsi_meta::Result<()> {
        let Some(owner) = plan.context().lookup_local::<SessionSurfacesContract>() else {
            return Ok(());
        };
        let mount_def = ToolDefinition::new(
            "ui_mount",
            "Publish or update a live Session-scoped UI surface in the user's workbench (up to 8 surfaces per Session). Kind `declarative` renders a safe `rsi-ui-protocol` `UiView` (`title`, `elements`: `text`, `code`, `field`, `input`, `button`) with closed Host `actions` (`prefill_prompt`, `open_diff`, `copy_text`). Returns `{ surface_id, revision, published, attached_observers }` where `published` indicates Host memory admission.",
            mount_schema(),
        )
        .map_err(meta_err)?
        .with_scheduling(ToolScheduling::Exclusive);

        let unmount_def = ToolDefinition::new(
            "ui_unmount",
            "Remove a live Session-scoped UI surface by `surface_id`, optionally guarded by `expected_revision` (returning `stale_surface_revision` without removing a newer revision on mismatch).",
            unmount_schema(),
        )
        .map_err(meta_err)?
        .with_scheduling(ToolScheduling::Exclusive);

        let lease = plan
            .local::<ToolRegistrarContract>()?
            .register_batch(vec![
                ToolRegistration {
                    definition: mount_def,
                    output: None,
                    run_policy: ToolRunPolicy::execution(Duration::from_secs(5)),
                    executor: Arc::new(MountExecutor {
                        owner: owner.clone(),
                    }),
                },
                ToolRegistration {
                    definition: unmount_def,
                    output: None,
                    run_policy: ToolRunPolicy::execution(Duration::from_secs(5)),
                    executor: Arc::new(UnmountExecutor { owner }),
                },
            ])
            .map_err(meta_err)?;

        plan.defer(
            "withdraw Session surface Tools",
            Box::new(move || {
                Box::pin(async move {
                    lease.retire().map_err(|e| e.to_string())?;
                    Ok(())
                })
            }),
        )
    }
}

fn mount_schema() -> Value {
    json!({
        "type": "object",
        "required": ["surface_id", "kind"],
        "properties": {
            "surface_id": {
                "type": "string",
                "description": "Stable Session-local surface identifier (1..=128 ASCII [A-Za-z0-9._-])."
            },
            "slot": {
                "type": "string",
                "enum": ["right_dock_tab", "transcript_card"],
                "description": "Workbench placement (defaults to right_dock_tab)."
            },
            "kind": {
                "type": "string",
                "enum": ["declarative", "sandbox_esm"],
                "description": "Surface execution model (`declarative` Host-rendered UiView or opaque-origin `sandbox_esm` ES module)."
            },
            "view": {
                "type": "object",
                "required": ["title", "elements"],
                "description": "Declarative UiView (`title` + `elements` array where each element has `kind`: `text` {text}, `code` {text}, `field` {label, value}, `input` {name, label, value, multiline}, or `button` {action, label}).",
                "properties": {
                    "title": { "type": "string" },
                    "elements": {
                        "type": "array",
                        "items": {
                            "type": "object",
                            "required": ["kind"],
                            "properties": {
                                "kind": { "type": "string", "enum": ["text", "code", "field", "input", "button"] },
                                "text": { "type": "string" },
                                "label": { "type": "string" },
                                "value": { "type": "string" },
                                "name": { "type": "string" },
                                "multiline": { "type": "boolean" },
                                "action": { "type": "string" }
                            }
                        }
                    }
                }
            },
            "actions": {
                "type": "object",
                "description": "Map of action_name -> action spec (`{ kind: 'prefill_prompt', template }`, `{ kind: 'open_diff', path? }`, or `{ kind: 'copy_text', text }`) referenced by `button` elements.",
                "additionalProperties": {
                    "type": "object",
                    "required": ["kind"],
                    "properties": {
                        "kind": { "type": "string", "enum": ["prefill_prompt", "open_diff", "copy_text"] },
                        "template": { "type": "string" },
                        "path": { "type": "string" },
                        "text": { "type": "string" }
                    }
                }
            },
            "title": {
                "type": "string",
                "description": "Human-readable title for `sandbox_esm` surfaces (1..=256 bytes)."
            },
            "module_js": {
                "type": "string",
                "description": "ES module source exporting `render(root, api, props, theme)` for `sandbox_esm` (1..=262144 UTF-8 bytes)."
            },
            "style_css": {
                "type": "string",
                "description": "Optional scoped stylesheet for `sandbox_esm` (<= 65536 UTF-8 bytes)."
            },
            "props": {
                "description": "Optional bounded JSON props passed to `render(root, api, props, theme)` (<= 65536 encoded bytes)."
            },
            "capabilities": {
                "type": "array",
                "items": {
                    "type": "string",
                    "enum": ["prefill_prompt", "open_diff", "copy_text", "workspace_read_text"]
                },
                "description": "Declared Host RPC capabilities for `sandbox_esm` frames."
            }
        }
    })
}

fn unmount_schema() -> Value {
    json!({
        "type": "object",
        "required": ["surface_id"],
        "additionalProperties": false,
        "properties": {
            "surface_id": { "type": "string" },
            "expected_revision": { "type": "integer", "minimum": 1 }
        }
    })
}

fn encode_tool_result(
    payload: &impl serde::Serialize,
    is_error: bool,
) -> rsi_tools_protocol::Result<ToolResult> {
    let value = serde_json::to_value(payload).expect("serializable surface receipt");
    let text = serde_json::to_string(payload).expect("serializable surface receipt");
    ToolResult::new(value, vec![ToolContent::Text { text }], is_error)
}

#[derive(Debug)]
struct MountExecutor {
    owner: Arc<SessionSurfaces>,
}

#[async_trait]
impl ToolExecutor for MountExecutor {
    async fn execute(
        &self,
        arguments: Value,
        execution: ToolExecution,
    ) -> rsi_tools_protocol::Result<ToolResult> {
        let caller = execution
            .extension::<AgentCallerAuthority>()
            .ok_or_else(|| {
                ToolError::InvalidInput("ui_mount requires an active native Agent Session".into())
            })?;
        let parsed: MountSurfaceRequest = match serde_json::from_value(arguments) {
            Ok(req) => req,
            Err(err) => {
                return encode_tool_result(
                    &json!({
                        "code": "invalid_surface",
                        "message": format!("invalid ui_mount arguments: {err}"),
                    }),
                    true,
                );
            }
        };
        match self
            .owner
            .mount(caller.session_id(), caller.tool_effect_id(), parsed)
        {
            Ok(receipt) => encode_tool_result(&receipt, false),
            Err(err) => encode_tool_result(&err.to_domain_error(), true),
        }
    }
}

#[derive(Debug)]
struct UnmountExecutor {
    owner: Arc<SessionSurfaces>,
}

#[async_trait]
impl ToolExecutor for UnmountExecutor {
    async fn execute(
        &self,
        arguments: Value,
        execution: ToolExecution,
    ) -> rsi_tools_protocol::Result<ToolResult> {
        let caller = execution
            .extension::<AgentCallerAuthority>()
            .ok_or_else(|| {
                ToolError::InvalidInput("ui_unmount requires an active native Agent Session".into())
            })?;
        let parsed: UnmountSurfaceRequest = match serde_json::from_value(arguments) {
            Ok(req) => req,
            Err(err) => {
                return encode_tool_result(
                    &json!({
                        "code": "invalid_surface",
                        "message": format!("invalid ui_unmount arguments: {err}"),
                    }),
                    true,
                );
            }
        };
        match self.owner.unmount(caller.session_id(), &parsed) {
            Ok(receipt) => encode_tool_result(&receipt, false),
            Err(err) => encode_tool_result(&err.to_domain_error(), true),
        }
    }
}
