//! Session-owned permission selection and prepared-action rules.
#![forbid(unsafe_code)]
#![warn(missing_docs)]

use async_trait::async_trait;
use rsi_agent_composition_protocol::{
    ContributionError, ContributionKind, ContributionRegistrarContract, ContributionRegistration,
    ContributionResult, DomainHandle, DomainRegistrarContract, SessionCommand,
    SessionCommandContext, SessionCommandOutput, SessionCommandRegistration, SessionProjection,
    SessionProjectionContext, session_permission_domain,
};
use rsi_agent_session_protocol::{
    CommandArguments, ContributionId, PermissionRule, PermissionScope, PermissionState,
    ProjectionValue, SessionCommandDescriptor, SessionPermission,
};
use rsi_meta::{ActivationPlan, ConfigValue, MetaError, PluginFactory, PreparedActivation};
use std::sync::Arc;
use tokio_util::sync::CancellationToken;

/// Contributes the permission domain and its owner commands.
#[derive(Clone, Copy, Debug, Default)]
pub struct PermissionFactory;

#[derive(Debug)]
enum Edit {
    Select,
    Remember,
}

#[derive(Debug)]
struct Editor {
    state: DomainHandle<Option<PermissionState>>,
    edit: Edit,
    auto: Option<Arc<dyn rsi_settings_protocol::SettingsScope>>,
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct PromptOnly {
    approval: rsi_agent_session_protocol::ApprovalPromptPolicy,
}

#[derive(serde::Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
enum Change {
    Save { rule: PermissionRule },
    Forget { scope: PermissionScope },
}

fn check_sandbox(
    header: &rsi_agent_session_protocol::SessionHeader,
    requested: rsi_sandbox::SandboxMode,
) -> ContributionResult<()> {
    if SessionPermission::bounded_sandbox(header, requested) != requested {
        return Err(invalid(
            "Permission selection exceeds the delegated sandbox",
        ));
    }
    Ok(())
}

#[async_trait]
impl SessionCommand for Editor {
    async fn execute(
        &self,
        ctx: &SessionCommandContext,
        args: &CommandArguments,
        stop: CancellationToken,
    ) -> ContributionResult<SessionCommandOutput> {
        use serde::Deserialize as _;
        if stop.is_cancelled() {
            return Err(ContributionError::Closed);
        }
        let (revision, current) = self.state.current(&ctx.domains).map_err(invalid)?;
        let mut state = current.unwrap_or_default();
        match self.edit {
            Edit::Select => {
                let next = if let Some(name) = args.value().as_str() {
                    SessionPermission::standard(name.trim()).map_err(invalid)?
                } else if args.value().get("preset").is_some() {
                    SessionPermission::deserialize(args.value()).map_err(invalid)?
                } else {
                    let prompt = PromptOnly::deserialize(args.value()).map_err(invalid)?;
                    let mut selection = state
                        .selection
                        .take()
                        .or_else(|| ctx.header.settings().permission().cloned())
                        .unwrap_or_else(|| {
                            SessionPermission::standard(ctx.header.settings().sandbox().as_str())
                                .expect("standard sandbox")
                        });
                    selection.approval = prompt.approval;
                    selection
                };
                if next.is_auto()
                    && self
                        .auto
                        .as_ref()
                        .and_then(|scope| scope.get().ok())
                        .is_none_or(|snapshot| snapshot.value["enabled"] != true)
                {
                    return Err(invalid(
                        rsi_agent_session_protocol::auto_review::UNAVAILABLE,
                    ));
                }
                check_sandbox(&ctx.header, next.sandbox)?;
                state.selection = Some(next);
            }
            Edit::Remember => match Change::deserialize(args.value()).map_err(invalid)? {
                Change::Save { rule } => {
                    check_sandbox(&ctx.header, rule.scope.sandbox)?;
                    if rule.scope.coordinates.location() != ctx.header.coordinates().location() {
                        return Err(invalid("Rule belongs to another execution location"));
                    }
                    if let Some(saved) = state.rules.iter_mut().find(|r| r.scope == rule.scope) {
                        saved.allow = rule.allow;
                    } else {
                        state.rules.push(rule);
                    }
                }
                Change::Forget { scope } => state.rules.retain(|r| r.scope != scope),
            },
        }
        let next = (state != PermissionState::default()).then_some(state);
        Ok(vec![self.state.propose(revision, &next).map_err(invalid)?].into())
    }
}

#[derive(serde::Serialize)]
struct Effective<'a> {
    preset: Option<&'a str>,
    sandbox: rsi_sandbox::SandboxMode,
    approval: rsi_agent_session_protocol::ApprovalPromptPolicy,
    #[serde(skip_serializing_if = "<[PermissionRule]>::is_empty")]
    rules: &'a [PermissionRule],
}

#[derive(Debug)]
struct PolicyView(DomainHandle<Option<PermissionState>>);

#[async_trait]
impl SessionProjection for PolicyView {
    async fn project(
        &self,
        ctx: &SessionProjectionContext,
        _: CancellationToken,
    ) -> ContributionResult<ProjectionValue> {
        let header = ctx.header();
        let (_, selected) = self.0.current(ctx.domains()).map_err(invalid)?;
        let state = selected.unwrap_or_default();
        let permission = state.selection.as_ref().or(header.settings().permission());
        let view = Effective {
            preset: permission.map(|value| value.preset.as_str()),
            sandbox: SessionPermission::bounded_sandbox(
                header,
                permission.map_or(header.settings().sandbox(), |value| value.sandbox),
            ),
            approval: permission.map_or_else(
                || SessionPermission::initial_approval(header),
                |value| value.approval,
            ),
            rules: &state.rules,
        };
        if view.rules.is_empty() {
            ProjectionValue::from_bounded(&view)
        } else {
            ProjectionValue::encode(&view)
        }
        .map_err(invalid)
    }
}

fn invalid(error: impl std::fmt::Display) -> ContributionError {
    ContributionError::Invalid(error.to_string())
}

#[async_trait]
impl PluginFactory for PermissionFactory {
    fn prepare(&self, config: &ConfigValue) -> rsi_meta::Result<PreparedActivation> {
        if !config.is_null() {
            return Err(MetaError::InvalidInput(
                "Session permission takes no configuration".into(),
            ));
        }
        Ok(PreparedActivation::unchanged()
            .requiring_local::<DomainRegistrarContract>()
            .requiring_local::<ContributionRegistrarContract>())
    }

    async fn activate(&self, plan: ActivationPlan) -> rsi_meta::Result<()> {
        let definition =
            session_permission_domain().map_err(|e| MetaError::Activation(e.to_string()))?;
        let context = plan.context().registration_context()?;
        let (state, domain) = definition
            .register(plan.local::<DomainRegistrarContract>()?.as_ref(), &context)
            .map_err(|e| MetaError::Activation(e.to_string()))?;
        let registrar = plan.local::<ContributionRegistrarContract>()?;
        let auto = plan
            .context()
            .lookup_local::<rsi_settings_protocol::SettingsContract>()
            .and_then(|settings| settings.scope("rsi.auto-review").ok());
        let mut registrations = Vec::with_capacity(3);
        for (edit, id, name, description) in [
            (
                Edit::Select,
                SessionPermission::COMMAND,
                "permission",
                "Select this Session's permission preset",
            ),
            (
                Edit::Remember,
                SessionPermission::REMEMBER,
                "remember-permission",
                "Save or revoke one exact prepared action",
            ),
        ] {
            let id = ContributionId::new(id).expect("static permission command");
            let descriptor = SessionCommandDescriptor::new(
                id.clone(),
                name,
                description,
                !matches!(edit, Edit::Remember),
                matches!(edit, Edit::Select).then(|| {
                    rsi_agent_session_protocol::ComposerCommandInput::Text {
                        attachments: false,
                        hint: "<preset>".into(),
                    }
                }),
            )
            .map_err(|e| MetaError::Activation(e.to_string()))?;
            let command = SessionCommandRegistration::new(
                descriptor,
                Arc::new(Editor {
                    state: state.clone(),
                    edit,
                    auto: auto.clone(),
                }),
            );
            registrations.push(
                registrar
                    .register(
                        &context,
                        ContributionRegistration::new(id, 10, ContributionKind::Command(command)),
                    )
                    .map_err(|e| MetaError::Activation(e.to_string()))?,
            );
        }
        registrations.push(
            registrar
                .register(
                    &context,
                    ContributionRegistration::new(
                        ContributionId::new(SessionPermission::VIEW)
                            .expect("static permission view"),
                        10,
                        ContributionKind::Projection(Arc::new(PolicyView(state))),
                    ),
                )
                .map_err(|e| MetaError::Activation(e.to_string()))?,
        );
        plan.defer(
            "withdraw Session permission",
            Box::new(move || {
                Box::pin(async move {
                    drop(registrations);
                    drop(domain);
                    Ok(())
                })
            }),
        )
    }
}

#[cfg(test)]
rsi_persistence_testkit::payload_contract!(
    persistence_permission,
    Option<PermissionState>,
    SessionPermission::VERSION,
    format!(
        "tests/fixtures/persistence/permission-v{}.json",
        SessionPermission::VERSION
    ),
    {
        use rsi_agent_session_protocol::{ExecutionCoordinates, ExecutionLocation};
        vec![
            None,
            Some(PermissionState {
                selection: Some(SessionPermission::standard("danger-full-access").unwrap()),
                ..Default::default()
            }),
            Some(PermissionState {
                selection: Some(SessionPermission::standard("auto").unwrap()),
                rules: vec![PermissionRule {
                    scope: PermissionScope {
                        tool_name: "read_file".into(),
                        request_sha256: "a".repeat(64),
                        coordinates: ExecutionCoordinates::new(ExecutionLocation::Local, "/work")
                            .unwrap(),
                        target_revision: Some(0),
                        workspace: None,
                        sandbox: rsi_sandbox::SandboxMode::WorkspaceWrite,
                    },
                    allow: true,
                }],
            }),
        ]
    },
    |path: &std::path::Path, version| {
        use rsi_agent_session_protocol::{DomainIdentity, DomainSnapshot, DomainStateValue};
        let corpus: serde_json::Value =
            serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
        for sample in corpus["payload"]["samples"].as_array().unwrap() {
            let old = DomainSnapshot::new(
                DomainIdentity::new(SessionPermission::DOMAIN, version).unwrap(),
                DomainStateValue::new(serde_json::from_str(sample.as_str().unwrap()).unwrap())
                    .unwrap(),
            );
            assert!(PermissionState::from_snapshot(&old).is_err());
        }
    }
);
