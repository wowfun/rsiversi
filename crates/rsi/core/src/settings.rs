use async_trait::async_trait;
use rsi_agent_session_protocol::{
    ApprovalPromptPolicy, FrozenAgentSettings, MAXIMUM_AGENT_TREE_DEPTH as DEPTH,
    MAXIMUM_DURABLE_AGENT_TREE_NODES as NODES,
};
use rsi_meta::{ActivationPlan, ConfigValue, PluginFactory, PreparedActivation};
use rsi_sandbox::SandboxMode;
use rsi_settings_protocol::{SettingsContract, SettingsError, SettingsSpec, ValidateWith};
use rsi_shell_native::{
    DEFAULT_SHELL_TIMEOUT_MS, MAXIMUM_SHELL_STREAM_BYTES, MAXIMUM_SHELL_TIMEOUT_MS,
    SHELL_STREAM_CAPTURE_BYTES,
};
use serde_json::{Value, json};
use std::sync::Arc;

pub(crate) const SETTINGS_FACTORY: &str = "rsi.agent.defaults";
const SETTINGS_NAMESPACE: &str = "rsi.agent";

use rsi_session_protocol::{AgentSettingsContract, AgentSettingsSource, SessionError};

#[derive(Debug)]
struct Service {
    scope: Arc<dyn rsi_settings_protocol::SettingsScope>,
    team: Arc<dyn rsi_settings_protocol::SettingsScope>,
    review: Arc<dyn rsi_settings_protocol::SettingsScope>,
}

impl Service {
    fn read_defaults<T>(
        &self,
        read: impl FnOnce(&serde_json::Map<String, Value>, Option<&Value>) -> serde_json::Result<T>,
    ) -> rsi_session_protocol::Result<T> {
        let snapshot = self
            .scope
            .get()
            .map_err(|error| SessionError::Backend(error.to_string()))?;
        let fields = snapshot
            .value
            .as_object()
            .filter(|fields| fields.contains_key("default_model"))
            .ok_or(SessionError::SetupRequired)?;
        let mut selected = fields.get("permission_default");
        let fallback;
        if let Some(permission) = selected
            && permission["preset"] == "auto"
            && self
                .review
                .get()
                .map_err(|error| SessionError::Backend(error.to_string()))?
                .value["enabled"]
                != true
        {
            let mode = if permission["sandbox"] == "read-only" {
                "read-only"
            } else {
                "workspace-write"
            };
            fallback = json!({"preset":mode, "sandbox":mode, "approval":permission["approval"]});
            selected = Some(&fallback);
        }
        read(fields, selected).map_err(|error| SessionError::Backend(error.to_string()))
    }
}

impl AgentSettingsSource for Service {
    fn team_default_enabled(&self) -> rsi_session_protocol::Result<bool> {
        let settings = self
            .team
            .get()
            .map_err(|e| SessionError::Backend(e.to_string()))?;
        Ok(settings.value["default_enabled"] == true)
    }

    fn current(&self) -> rsi_session_protocol::Result<FrozenAgentSettings> {
        self.read_defaults(|fields, selected| {
            // A selected permission replaces the sandbox field in a frozen session.
            let settings = fields.iter().filter_map(|(key, value)| match key.as_str() {
                "permission_default" | "skip_confirmations" => None,
                "sandbox" => Some(("sandbox", selected.unwrap_or(value))),
                key => Some((key, value)),
            });
            serde::Deserialize::deserialize(serde::de::value::MapDeserializer::new(settings))
        })
    }

    fn current_policy(&self) -> rsi_session_protocol::Result<(SandboxMode, ApprovalPromptPolicy)> {
        self.read_defaults(|fields, selected| {
            #[derive(serde::Deserialize)]
            struct Limits {
                sandbox: SandboxMode,
                approval: ApprovalPromptPolicy,
            }
            if let Some(preset) = selected {
                let limits: Limits = serde::Deserialize::deserialize(preset)?;
                Ok((limits.sandbox, limits.approval))
            } else {
                Ok((
                    serde::Deserialize::deserialize(&fields["sandbox"])?,
                    ApprovalPromptPolicy::default(),
                ))
            }
        })
    }
}

/// Ordinary Settings consumer for the standard Service Host.
#[derive(Clone, Debug, Default)]
pub(crate) struct AgentSettingsFactory;

#[async_trait]
impl PluginFactory for AgentSettingsFactory {
    fn prepare(&self, desired: &ConfigValue) -> rsi_meta::Result<PreparedActivation> {
        if !desired.is_null() && !desired.as_object().is_some_and(serde_json::Map::is_empty) {
            return Err(rsi_meta::MetaError::InvalidInput(
                "Agent defaults configuration must be null or empty".into(),
            ));
        }
        Ok(PreparedActivation::new(Value::Null).requiring_local::<SettingsContract>())
    }

    async fn activate(&self, plan: ActivationPlan) -> rsi_meta::Result<()> {
        let settings = plan.local::<SettingsContract>()?;
        let registration = settings
            .register(SettingsSpec {
                namespace: SETTINGS_NAMESPACE.into(),
                defaults: json!({
                    "settings_id": "standard",
                    "system_prompt": "You are a careful coding agent.",
                    "sandbox": "workspace-write",
                    "require_approval": false,
                }),
                base: json!({}),
                metadata: metadata(),
                validator: Arc::new(ValidateWith(validate_settings)),
            })
            .map_err(|error| settings_meta(&error))?;
        let shell = settings
            .register(limits(
                "rsi.shell",
                "Foreground timeout and per-stream output limits for new shell commands.",
                [
                    (
                        "timeout_ms",
                        1,
                        DEFAULT_SHELL_TIMEOUT_MS,
                        MAXIMUM_SHELL_TIMEOUT_MS,
                    ),
                    (
                        "output_bytes",
                        1,
                        SHELL_STREAM_CAPTURE_BYTES as u64,
                        MAXIMUM_SHELL_STREAM_BYTES as u64,
                    ),
                ],
            ))
            .map_err(|error| settings_meta(&error))?;
        let subagent = settings
            .register(subagent_settings())
            .map_err(|error| settings_meta(&error))?;
        let history = settings
            .register(flags(
                "rsi.history",
                "Allow Agents to search the current workspace's saved Sessions.",
                [("agent_search_enabled", false)],
            ))
            .map_err(|e| settings_meta(&e))?;
        let review = settings
            .register(flags(
                "rsi.auto-review",
                "Offer automatic review and allow low-risk calls to bypass the reviewer.",
                [("enabled", false), ("safe_calls", true)],
            ))
            .map_err(|e| settings_meta(&e))?;
        let team = settings
            .register(flags(
                "rsi.team",
                "Enable shared tasks for new root sessions and independent forks.",
                [("default_enabled", false)],
            ))
            .map_err(|e| settings_meta(&e))?;
        let service = Service {
            scope: registration.scope.clone(),
            team: team.scope.clone(),
            review: review.scope.clone(),
        };
        let service: Arc<dyn AgentSettingsSource> = Arc::new(service);
        plan.provide_local::<AgentSettingsContract>(service)?;
        plan.defer(
            "withdraw Agent defaults",
            Box::new(move || {
                Box::pin(async move {
                    drop((registration, shell, subagent, history, review, team));
                    Ok(())
                })
            }),
        )
    }
}

fn limits(
    namespace: &str,
    description: &str,
    fields: [(&'static str, u64, u64, u64); 2],
) -> SettingsSpec {
    let mut defaults = serde_json::Map::new();
    let mut properties = serde_json::Map::new();
    for (key, min, default, max) in fields {
        defaults.insert(key.into(), default.into());
        properties.insert(
            key.into(),
            json!({"type":"integer","minimum":min,"maximum":max,"default":default}),
        );
    }
    SettingsSpec {
        namespace: namespace.into(),
        defaults: Value::Object(defaults),
        base: json!({}),
        metadata: rsi_settings_protocol::SettingsMetadata {
            applies: rsi_settings_protocol::SettingsApply::Live,
            description: description.into(),
            schema: json!({"type":"object","additionalProperties":false,"required":fields.map(|field|field.0),"properties":properties}),
            sensitive_fields: vec![],
        },
        validator: Arc::new(ValidateWith(move |value: &Value| {
            if value
                .as_object()
                .is_none_or(|object| object.len() != fields.len())
            {
                return Err(SettingsError::InvalidInput(
                    "Unknown execution limit".into(),
                ));
            }
            for (key, min, _, max) in fields {
                if !value[key]
                    .as_u64()
                    .is_some_and(|n| (min..=max).contains(&n))
                {
                    return Err(SettingsError::InvalidInput(format!(
                        "{key} must be an integer in {min}..={max}"
                    )));
                }
            }
            Ok(())
        })),
    }
}

fn flags<const N: usize>(
    namespace: &str,
    description: &str,
    fields: [(&'static str, bool); N],
) -> SettingsSpec {
    let mut defaults = json!({});
    let mut properties = json!({});
    for (name, default) in fields {
        defaults[name] = default.into();
        properties[name] = json!({"type":"boolean","default":default});
    }
    SettingsSpec {
        namespace: namespace.into(),
        defaults,
        base: json!({}),
        metadata: rsi_settings_protocol::SettingsMetadata {
            applies: rsi_settings_protocol::SettingsApply::Live,
            description: description.into(),
            schema: json!({"type":"object","additionalProperties":false,"required":fields.iter().map(|(name,_)|name).collect::<Vec<_>>(),"properties":properties}),
            sensitive_fields: vec![],
        },
        validator: Arc::new(ValidateWith(move |value: &Value| {
            if value.as_object().is_some_and(|v| v.len() == N)
                && fields.iter().all(|(key, _)| value[*key].is_boolean())
            {
                Ok(())
            } else {
                Err(SettingsError::InvalidInput(
                    "expected named boolean settings".into(),
                ))
            }
        })),
    }
}

fn subagent_settings() -> SettingsSpec {
    const DEFAULT_DEPTH: u64 = 1;
    const DEFAULT_LIVE: u64 = 8;
    let model_ref_schema = json!({
        "type": "object",
        "additionalProperties": false,
        "required": ["deployment", "model"],
        "properties": {
            "deployment": {"type": "string"},
            "model": {"type": "string"}
        }
    });
    SettingsSpec {
        namespace: "rsi.subagent".into(),
        defaults: json!({
            "enabled": false,
            "max_depth": DEFAULT_DEPTH,
            "max_live": DEFAULT_LIVE,
        }),
        base: json!({}),
        metadata: rsi_settings_protocol::SettingsMetadata {
            applies: rsi_settings_protocol::SettingsApply::Live,
            description: "Delegation depth, live descendant cap, optional default child model and optional child model allowlist for new delegations.".into(),
            schema: json!({
                "type": "object",
                "additionalProperties": false,
                "required": ["max_depth", "max_live"],
                "properties": {
                    "max_depth": {"type": "integer", "minimum": 0, "maximum": DEPTH as u64, "default": DEFAULT_DEPTH},
                    "max_live": {"type": "integer", "minimum": 1, "maximum": (NODES - 1) as u64, "default": DEFAULT_LIVE},
                    "enabled": {"type":"boolean","default":false},
                    "allow_parent_model": {"type":"boolean"},
                    "default_model": model_ref_schema,
                    "allowed_models": {
                        "type": "array",
                        "maxItems": 64,
                        "items": model_ref_schema
                    }
                }
            }),
            sensitive_fields: vec![],
        },
        validator: Arc::new(ValidateWith(validate_subagent_settings)),
    }
}

fn validate_subagent_settings(value: &Value) -> rsi_settings_protocol::Result<()> {
    let policy: rsi_agent_turn_protocol::SubagentModelPolicy =
        serde::Deserialize::deserialize(value)
            .map_err(|error| SettingsError::InvalidInput(error.to_string()))?;
    policy
        .validate()
        .map_err(|message| SettingsError::InvalidInput(message.into()))
}

fn metadata() -> rsi_settings_protocol::SettingsMetadata {
    rsi_settings_protocol::SettingsMetadata {
        schema: json!({
            "type":"object", "additionalProperties":false,
            "required":["settings_id","system_prompt","sandbox","require_approval"],
            "properties": {
                "settings_id":{"type":"string","description":"Immutable settings identity captured in each Session."},
                "system_prompt":{"type":"string"},
                "default_model":{"type":"object","additionalProperties":false,"required":["deployment","model"],"properties":{"deployment":{"type":"string"},"model":{"type":"string"}}},
                "default_reasoning_effort":{"type":["string","null"],"minLength":1,"maxLength":32,"pattern":"^[A-Za-z0-9_-]+$"},
                "output_budgets":{"type":"array","maxItems":256,"description":"Session-frozen exact model request caps; capacity reserves do not set request caps.","items":{"type":"object","additionalProperties":false,"required":["model","max_output_tokens"],"properties":{"model":{"type":"object","additionalProperties":false,"required":["deployment","model"],"properties":{"deployment":{"type":"string"},"model":{"type":"string"}}},"max_output_tokens":{"type":"integer","minimum":1,"maximum":1_000_000}}}},
                "pricing":{"type":"array","maxItems":256,"description":"Session-frozen exact deployment/endpoint/model quotes in integer currency billionths per token; validated by the Agent price table."},
                "sandbox":{"enum":["read-only","workspace-write","danger-full-access"]},
                "permission_default":{"type":"object","additionalProperties":false,"required":["preset","sandbox","approval"],"properties":{"preset":{"type":"string","minLength":1},"sandbox":{"enum":["read-only","workspace-write","danger-full-access"]},"approval":{"enum":["ask","never"]}}},
                "require_approval":{"type":"boolean"},
                "skip_confirmations":{"type":"array","items":{"type":"string","minLength":1},"uniqueItems":true,"description":"Permission presets whose introduction the owner has dismissed."},

            }
        }),
        applies: rsi_settings_protocol::SettingsApply::NewSession,
        description: "New conversations capture these values. Existing drafts and durable Sessions keep their original defaults; explicit Turn inputs retain their existing override rules.".into(),
        sensitive_fields: vec![],
    }
}

fn validate_settings(value: &Value) -> rsi_settings_protocol::Result<()> {
    #[derive(serde::Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Configuration<'a> {
        settings_id: &'a str,
        system_prompt: &'a str,
        #[serde(default)]
        default_model: Option<rsi_ai_protocol::ModelRef>,
        default_reasoning_effort: Option<rsi_ai_protocol::ReasoningEffortId>,
        #[serde(default, rename = "pricing")]
        _pricing: rsi_agent_session_protocol::PriceTable,
        #[serde(default, rename = "output_budgets")]
        _output_budgets: rsi_agent_session_protocol::OutputBudgetTable,
        #[serde(rename = "sandbox")]
        _sandbox: rsi_sandbox::SandboxMode,
        permission_default: Option<rsi_agent_session_protocol::SessionPermission>,
        #[serde(default)]
        skip_confirmations: Vec<&'a str>,
        #[serde(rename = "require_approval")]
        _require_approval: bool,
    }
    let config: Configuration<'_> = serde::Deserialize::deserialize(value)
        .map_err(|error| SettingsError::InvalidInput(error.to_string()))?;
    let mut seen = std::collections::BTreeSet::new();
    for preset in config.skip_confirmations {
        rsi_agent_session_protocol::validate_identifier("permission preset", preset)
            .map_err(|e| SettingsError::InvalidInput(e.to_string()))?;
        if !seen.insert(preset) {
            return Err(SettingsError::InvalidInput(
                "duplicate permission preset".into(),
            ));
        }
    }
    if let Some(permission) = config.permission_default {
        permission
            .validate()
            .map_err(|error| SettingsError::InvalidInput(error.to_string()))?;
    } else if value.get("permission_default").is_some() {
        return Err(SettingsError::InvalidInput(
            "permission_default requires a resolved preset".into(),
        ));
    }
    if value.get("default_model").is_some() && config.default_model.is_none() {
        return Err(SettingsError::InvalidInput(
            "default_model must be absent or an exact deployment/model object".into(),
        ));
    }
    if config.default_reasoning_effort.is_some() && config.default_model.is_none() {
        return Err(SettingsError::InvalidInput(
            "default effort requires a default model".into(),
        ));
    }
    FrozenAgentSettings::validate_metadata(config.settings_id, config.system_prompt)
        .map_err(|error| SettingsError::InvalidInput(error.to_string()))
}

fn settings_meta(error: &SettingsError) -> rsi_meta::MetaError {
    rsi_meta::MetaError::Activation(error.to_string())
}

#[cfg(test)]
mod tests {
    use super::{ApprovalPromptPolicy, SandboxMode, validate_settings};
    use rsi_meta::{FiberHandle, ResolvedFactory, Runtime, UpdateMode};
    use rsi_session_protocol::AgentSettingsContract;
    use rsi_settings_protocol::SettingsContract;
    use serde_json::json;
    use std::sync::Arc;

    #[test]
    fn prices_are_checked_even_before_a_default_model_is_selected() {
        let route = json!({
            "model":{"deployment":"fixture","model":"text"},
            "endpoint_fingerprint":"endpoint", "currency":"USD", "input_nanos":1, "output_nanos":2
        });
        let mut value = json!({
            "settings_id":"test", "system_prompt":"prompt", "sandbox":"read-only",
            "require_approval":false, "pricing":[route],
        });
        validate_settings(&value).unwrap();
        value["pricing"].as_array_mut().unwrap().push(route);
        assert!(validate_settings(&value).is_err());
    }

    #[test]
    fn standing_permissions_remain_typed_without_a_model_route() {
        for sandbox in ["read-only", "workspace-write", "danger-full-access"] {
            for require_approval in [false, true] {
                let mut value = json!({
                    "settings_id":"test", "system_prompt":"", "sandbox":sandbox,
                    "require_approval":require_approval,
                });
                validate_settings(&value).unwrap();
                value["require_approval"] = json!("false");
                assert!(validate_settings(&value).is_err());
                value["require_approval"] = json!(require_approval);
                value["sandbox"] = json!("unknown");
                assert!(validate_settings(&value).is_err());
                value.as_object_mut().unwrap().remove("sandbox");
                assert!(validate_settings(&value).is_err());
            }
        }
    }

    #[test]
    fn decoded_output_policy_is_validated_before_settings_admission() {
        let mut value = json!({
            "settings_id":"test", "system_prompt":"", "sandbox":"workspace-write",
            "require_approval":false,
            "output_budgets":[{"model":{"deployment":"fixture","model":"model"},"max_output_tokens":32768}],
        });
        validate_settings(&value).unwrap();
        for cap in [0, 1_000_001] {
            value["output_budgets"][0]["max_output_tokens"] = json!(cap);
            assert!(validate_settings(&value).is_err());
        }
        value["output_budgets"][0]["max_output_tokens"] = json!(32768);
        let duplicate = value["output_budgets"][0].clone();
        value["output_budgets"]
            .as_array_mut()
            .unwrap()
            .push(duplicate);
        assert!(validate_settings(&value).is_err());
    }

    async fn install_settings(runtime: &Runtime, initial: serde_json::Value) -> [FiberHandle; 3] {
        let root = runtime.root();
        let install = |id: &'static str, factory| {
            root.apply(
                ResolvedFactory::linked(id, "test", UpdateMode::Replayable, factory),
                json!(null),
            )
        };
        let memory = rsi_settings_testkit::MemorySettingsProviderFactory::new(initial);
        [
            install("settings-memory", Arc::new(memory)).await.unwrap(),
            install("settings", Arc::new(rsi_settings::SettingsFactory))
                .await
                .unwrap(),
            install("defaults", Arc::new(super::AgentSettingsFactory))
                .await
                .unwrap(),
        ]
    }

    async fn check_subagent_defaults(child: &dyn rsi_settings_protocol::SettingsScope) {
        let defaults = json!({"enabled": false, "max_depth": 1, "max_live": 8});
        assert_eq!(*child.get().unwrap().value, defaults);
        let schema = super::subagent_settings().metadata.schema;
        for field in ["max_depth", "max_live"] {
            assert_eq!(schema["properties"][field]["default"], defaults[field]);
        }
        assert!(child.replace(0, json!({"enabled":true})).await.is_err());
        assert!(
            child
                .replace(0, json!({"allow_parent_model":null}))
                .await
                .is_err()
        );
        assert!(child.replace(0, json!({"max_live":-1})).await.is_err());
        assert!(child.replace(0, json!({"max_depth":9})).await.is_err());
        assert!(child.replace(0, json!({"max_depth":0})).await.is_ok());
        assert!(
            child
                .replace(1, json!({"default_model":null}))
                .await
                .is_err()
        );
        assert!(
            child
                .replace(1, json!({"allowed_models":null}))
                .await
                .is_err()
        );
        assert!(
            child
                .replace(
                    1,
                    json!({
                        "allowed_models": [
                            {"deployment": "fixture", "model": "fast"},
                            {"deployment": "fixture", "model": "fast"}
                        ]
                    })
                )
                .await
                .is_err()
        );
        let child_with_models = child
            .replace(
                1,
                json!({
                    "max_depth": 2,
                    "default_model": {"deployment": "fixture", "model": "fast"},
                    "allowed_models": [{"deployment": "fixture", "model": "fast"}]
                }),
            )
            .await
            .unwrap();
        assert_eq!(child_with_models.value["default_model"]["model"], "fast");
        assert_eq!(
            child_with_models.value["allowed_models"][0]["model"],
            "fast"
        );
        let explicit = child
            .replace(
                2,
                json!({
                    "allowed_models": [], "max_depth": 8, "max_live": 4095
                }),
            )
            .await
            .unwrap();
        assert_eq!(explicit.value["max_depth"], 8);
        assert_eq!(explicit.value["max_live"], 4095);
        assert_eq!(*child.replace(3, json!({})).await.unwrap().value, defaults);
    }

    #[tokio::test]
    async fn defaults_read_current_validated_settings_and_retire_with_their_scope() {
        let runtime = Runtime::default();
        let [provider, settings_fiber, defaults_fiber] = install_settings(
            &runtime,
            json!({
                "rsi.agent": { "default_model": {"deployment": "fixture", "model": "old"} }
            }),
        )
        .await;
        let defaults = runtime
            .root()
            .lookup_local::<AgentSettingsContract>()
            .unwrap();
        let old = defaults.current().unwrap();
        let settings = runtime.root().lookup_local::<SettingsContract>().unwrap();
        let scope = settings.scope("rsi.agent").unwrap();
        let shell = settings.scope("rsi.shell").unwrap();
        let history = settings.scope("rsi.history").unwrap();
        let review = settings.scope("rsi.auto-review").unwrap();
        assert_eq!(history.get().unwrap().value["agent_search_enabled"], false);
        assert_eq!(review.get().unwrap().value["enabled"], false);
        assert_eq!(review.get().unwrap().value["safe_calls"], true);
        history
            .replace(0, json!({"agent_search_enabled":true}))
            .await
            .unwrap();
        assert_eq!(history.get().unwrap().value["agent_search_enabled"], true);
        review
            .replace(0, json!({"enabled":true,"safe_calls":false}))
            .await
            .unwrap();
        assert_eq!(review.get().unwrap().value["safe_calls"], false);
        let child = settings.scope("rsi.subagent").unwrap();
        let team = settings.scope("rsi.team").unwrap();
        assert!(!defaults.team_default_enabled().unwrap());
        assert!(
            team.replace(0, json!({"default_enabled": 1}))
                .await
                .is_err()
        );
        team.replace(0, json!({"default_enabled": true}))
            .await
            .unwrap();
        assert!(defaults.team_default_enabled().unwrap());
        assert_eq!(shell.get().unwrap().value["timeout_ms"], 120_000);
        assert!(shell.replace(0, json!({"output_bytes":0})).await.is_err());
        let updated = shell
            .replace(0, json!({"output_bytes":1024}))
            .await
            .unwrap();
        assert_eq!(updated.value["timeout_ms"], 120_000);
        assert_eq!(updated.revision, 1);
        check_subagent_defaults(child.as_ref()).await;
        assert_eq!(scope.get().unwrap().revision, 0);
        scope
            .replace(
                0,
                json!({"default_model": {"deployment": "fixture", "model": "new"}}),
            )
            .await
            .unwrap();
        assert_ne!(defaults.current().unwrap(), old);
        assert_eq!(old.default_model().model(), "old");
        assert!(
            scope
                .replace(1, json!({"default_model": false}))
                .await
                .is_err()
        );
        assert_eq!(defaults.current().unwrap().default_model().model(), "new");
        assert!(defaults_fiber.dispose().await.is_clean());
        assert!(defaults.current().is_err());
        assert!(defaults.current_policy().is_err());
        assert!(settings_fiber.dispose().await.is_clean());
        assert!(provider.dispose().await.is_clean());
        assert!(runtime.shutdown().await.is_clean());
    }

    #[tokio::test]
    async fn disabled_review_narrows_only_new_auto_defaults_without_rewriting_settings() {
        let runtime = Runtime::default();
        let root = runtime.root();
        let _fibers = install_settings(&runtime, json!({})).await;
        let defaults = root.lookup_local::<AgentSettingsContract>().unwrap();
        let settings = root.lookup_local::<SettingsContract>().unwrap();
        let scope = settings.scope("rsi.agent").unwrap();
        let review = settings.scope("rsi.auto-review").unwrap();
        let raw = scope.replace(0,json!({
            "default_model":{"deployment":"fixture","model":"selected"},
            "permission_default":{"preset":"auto","sandbox":"danger-full-access","approval":"ask"}
        })).await.unwrap();
        for (version, enabled) in [(0, true), (1, false), (2, true)] {
            review
                .replace(version, json!({"enabled":enabled}))
                .await
                .unwrap();
            let draft = defaults.current().unwrap();
            let expected = if enabled {
                SandboxMode::DangerFullAccess
            } else {
                SandboxMode::WorkspaceWrite
            };
            assert_eq!(draft.permission().unwrap().is_auto(), enabled);
            assert_eq!(draft.sandbox(), expected);
            assert_eq!(
                defaults.current_policy().unwrap(),
                (expected, ApprovalPromptPolicy::Ask)
            );
            assert_eq!(scope.get().unwrap(), raw);
        }
        review.clear(3).await.unwrap();
        scope
            .replace(
                1,
                json!({
                    "default_model":{"deployment":"fixture","model":"selected"},
                    "permission_default":{"preset":"auto","sandbox":"read-only","approval":"never"}
                }),
            )
            .await
            .unwrap();
        assert_eq!(
            defaults.current_policy().unwrap(),
            (SandboxMode::ReadOnly, ApprovalPromptPolicy::Never)
        );
        assert!(runtime.shutdown().await.is_clean());
    }

    #[tokio::test]
    async fn unconfigured_defaults_stay_active_and_become_ready_without_reactivation() {
        let runtime = Runtime::default();
        let root = runtime.root();
        let [_, _, fiber] = install_settings(&runtime, json!({})).await;
        assert_eq!(fiber.snapshot().state, rsi_meta::FiberState::Active);
        let defaults = root.lookup_local::<AgentSettingsContract>().unwrap();
        let error = defaults.current().unwrap_err().to_string();
        assert!(error.contains("rsi.agent.default_model"));
        assert!(matches!(
            defaults.current_policy(),
            Err(rsi_session_protocol::SessionError::SetupRequired)
        ));
        let settings = root.lookup_local::<SettingsContract>().unwrap();
        let scope = settings.scope("rsi.agent").unwrap();
        let unconfigured = scope.get().unwrap().value;
        validate_settings(&unconfigured).unwrap();
        for change in [
            json!({"default_model":null}),
            json!({"sandbox":"unknown"}),
            json!({"turn_budget":{"maximum_tool_calls":999_999_999}}),
        ] {
            assert!(scope.replace(0, change).await.is_err());
        }
        scope
            .replace(
                0,
                json!({"default_model":{"deployment":"fixture","model":"selected"}}),
            )
            .await
            .unwrap();
        assert_eq!(
            defaults.current().unwrap().default_model().model(),
            "selected"
        );
        let assert_policy = || {
            let draft = defaults.current().unwrap();
            assert_eq!(
                defaults.current_policy().unwrap(),
                (draft.sandbox(), draft.approval_prompt_policy())
            );
        };
        assert_policy();
        let configured = scope.replace(1, json!({
            "default_model":{"deployment":"fixture","model":"selected"},
            "permission_default":{"preset":"read-only","sandbox":"read-only","approval":"never"}
        })).await.unwrap();
        assert_policy();
        assert_eq!(
            defaults.current().unwrap().permission().unwrap().preset,
            "read-only"
        );
        assert_eq!(configured.value["sandbox"], "workspace-write");
        assert_eq!(scope.get().unwrap(), configured);
        assert_eq!(fiber.snapshot().state, rsi_meta::FiberState::Active);
        assert!(runtime.shutdown().await.is_clean());
    }
}
