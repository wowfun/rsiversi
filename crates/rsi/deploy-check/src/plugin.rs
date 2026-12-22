use crate::now;
use crate::{
    AdmissionError, DeployCheckService, BrowserRegistryContract, GoalExplorer, IngressSource,
    Ledger, Policy, PolicyOwner,
};
use async_trait::async_trait;
use base64::{Engine, engine::general_purpose::STANDARD};
use rsi_api_protocol::{ApiError, ApiRegistrarContract, ApiRegistration, CallOrigin, json_handler};
use rsi_deploy_check_api::{Request, decimal};
use rsi_meta::{
    ActivationPlan, ConfigValue, LocalContract, MetaError, PluginFactory, PreparedActivation,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{collections::BTreeMap, path::PathBuf, sync::Arc};

#[derive(Debug)]
pub struct DeployCheckContract;
impl LocalContract for DeployCheckContract {
    const KEY: &'static str = "rsi.deploy-check";
    type Service = DeployCheckService;
}
#[derive(Debug, Default)]
pub struct DeployCheckFactory {
    #[cfg(feature = "test-support")]
    fixture_port: Option<u16>,
}
impl DeployCheckFactory {
    #[cfg(feature = "test-support")]
    pub fn with_fixture_network(port: u16) -> Self {
        Self {
            fixture_port: Some(port),
        }
    }
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Config {
    directory: PathBuf,
    #[serde(default)]
    runtime: Option<rsi_browser::RuntimeConfig>,
    #[serde(default)]
    listen: Option<std::net::SocketAddr>,
    #[serde(default)]
    sources: Vec<IngressSource>,
}
fn meta(e: impl std::fmt::Display) -> MetaError {
    MetaError::Activation(e.to_string())
}
fn invalid(e: impl std::fmt::Display) -> MetaError {
    MetaError::InvalidInput(e.to_string())
}

#[async_trait]
#[expect(
    clippy::too_many_lines,
    reason = "One ordered lifecycle retains ownership through failure and settlement"
)]
impl PluginFactory for DeployCheckFactory {
    fn prepare(&self, config: &ConfigValue) -> rsi_meta::Result<PreparedActivation> {
        let c: Config = Config::deserialize(config).map_err(invalid)?;
        if !c.directory.is_absolute()
            || c.sources.len() > 16
            || c.listen.is_some_and(|a| !a.ip().is_loopback())
        {
            return Err(invalid(
                "explicit private Deploy Check directory and loopback listener required",
            ));
        }
        if let Some(runtime) = c.runtime {
            runtime.validate().map_err(invalid)?;
        }
        let mut ids = std::collections::BTreeSet::new();
        for source in c.sources {
            crate::protocol::identity(&source.id).map_err(invalid)?;
            if source.credential.owner().as_str() != "rsi.deploy-check" || !ids.insert(source.id) {
                return Err(invalid(
                    "Deploy Check sources require unique identities and owner-local credentials",
                ));
            }
        }
        crate::require_native_platform().map_err(meta)?;
        Ok(PreparedActivation::unchanged()
            .requiring_local::<ApiRegistrarContract>()
            .requiring_local::<rsi_browser::RuntimePoolContract>()
            .requiring_local::<rsi_sandbox::SandboxContract>()
            .requiring_local::<rsi_credentials_protocol::CredentialsResolveContract>()
            .requiring_local::<rsi_credentials_protocol::CredentialsStatusContract>()
            .requiring_local::<rsi_session_protocol::FrozenSessionOwnerContract>()
            .requiring_local::<rsi_agent_composition_protocol::AgentCompositionContract>()
            .requiring_local::<rsi_workspace_protocol::WorkspaceRegistryContract>())
    }
    async fn activate(&self, plan: ActivationPlan) -> rsi_meta::Result<()> {
        crate::require_native_platform().map_err(meta)?;
        let config: Config =
            serde::Deserialize::deserialize(plan.config().as_ref()).map_err(meta)?;
        let directory = config.directory.clone();
        let (ledger, policy) = tokio::task::spawn_blocking(move || {
            let ledger = Ledger::open(&directory.join("ledger"), now())?;
            let policy = Arc::new(PolicyOwner::open(directory.join("policy"))?);
            Ok::<_, AdmissionError>((ledger, policy))
        })
        .await
        .map_err(meta)?
        .map_err(meta)?;
        let browser = match config.runtime {
            Some(config) => {
                let pool = plan.local::<rsi_browser::RuntimePoolContract>()?;
                #[cfg(feature = "test-support")]
                let runtime = if let Some(port) = self.fixture_port {
                    pool.acquire_with_fixture(config, port).await
                } else {
                    pool.acquire(config).await
                };
                #[cfg(not(feature = "test-support"))]
                let runtime = pool.acquire(config).await;
                Some(runtime.map_err(meta)?)
            }
            None => None,
        };
        let roots = Arc::new(crate::goal::BrowserRegistry::default());
        let roots_supply = plan
            .context()
            .provide_local::<BrowserRegistryContract>(roots.clone())?;
        let explorer = Arc::new(GoalExplorer {
            ledger: ledger.clone(),
            sessions: plan.local::<rsi_session_protocol::FrozenSessionOwnerContract>()?,
            composition: plan
                .local::<rsi_agent_composition_protocol::AgentCompositionContract>()?,
            workspaces: plan.local::<rsi_workspace_protocol::WorkspaceRegistryContract>()?,
            workspace: config.directory.join("workspace"),
            roots,
        });
        // Compile the native-effect path only where this owner admits activation.
        #[cfg(unix)]
        rsi_files_native_fs::create_absolute_directory_no_follow(&explorer.workspace)
            .map_err(meta)?;
        let credentials = plan.local::<rsi_credentials_protocol::CredentialsResolveContract>()?;
        let status_reader = plan.local::<rsi_credentials_protocol::CredentialsStatusContract>()?;
        let mut sources = BTreeMap::new();
        let mut distinct_slots = std::collections::BTreeSet::new();
        for source in config.sources {
            distinct_slots.insert(source.credential.slot().to_owned());
            match credentials.resolve(&source.credential).await {
                Ok(resolved) => {
                    sources.insert(source.id, resolved.secret);
                }
                Err(error) => {
                    if let Ok(legacy_ref) = rsi_credentials_protocol::CredentialRef::new(
                        "rsi.automation",
                        source.credential.slot(),
                    ) && matches!(
                        status_reader.status(&legacy_ref).await,
                        Ok(rsi_credentials_protocol::CredentialStatus {
                            availability:
                                rsi_credentials_protocol::CredentialAvailability::Configured {
                                    ..
                                },
                            ..
                        })
                    ) {
                        return Err(meta(format!(
                            "Deploy Check credential `{}` is missing; legacy credential `{}` is present and is never inherited automatically — configure `{}` and remove the legacy slot",
                            source.credential.account(),
                            legacy_ref.account(),
                            source.credential.account()
                        )));
                    }
                    return Err(meta(error));
                }
            }
        }
        let service = DeployCheckService::with_credential_diagnostics(
            ledger,
            policy.clone(),
            browser,
            sources,
            distinct_slots.into_iter().collect(),
            Some(status_reader),
            Some(explorer.clone()),
        );
        let protection_supply = plan
            .context()
            .provide_local::<rsi_session_protocol::SessionProtectionContract>(policy)?;
        let supply = plan
            .context()
            .provide_local::<DeployCheckContract>(service.clone())?;
        let registrar = plan.local::<ApiRegistrarContract>()?;
        let registrations = Arc::new(std::sync::Mutex::new(Vec::<ApiRegistration>::new()));
        let cleanup_registrations = registrations.clone();
        let cleanup_service = service.clone();
        plan.defer(
            "retire Deploy Check listener and attempts",
            Box::new(move || {
                Box::pin(async move {
                    let registrations = std::mem::take(
                        &mut *cleanup_registrations
                            .lock()
                            .map_err(|_| "Deploy Check registration lock poisoned")?,
                    );
                    futures_util::future::join_all(
                        registrations.into_iter().map(ApiRegistration::close),
                    )
                    .await;
                    cleanup_service.close().await;
                    drop(supply);
                    drop(protection_supply);
                    drop(roots_supply);
                    Ok(())
                })
            }),
        )?;
        for spec in rsi_deploy_check_api::operations() {
            let owner = service.clone();
            let explorer = explorer.clone();
            let expected = spec.id.name().to_owned();
            registrations.lock().map_err(meta)?.push(
                registrar
                    .register(
                        spec,
                        json_handler(move |context, request: Request| {
                            let owner = owner.clone();
                            let explorer = explorer.clone();
                            let matches = request.name() == expected;
                            async move {
                                if !matches {
                                    return Err(ApiError::Invalid(
                                        "Deploy Check operation mismatch".into(),
                                    ));
                                }
                                owner
                                    .api(context.origin, request, Some(explorer))
                                    .await
                                    .map(Ok::<_, Never>)
                            }
                        }),
                    )
                    .map_err(meta)?,
            );
        }
        if let Some(address) = config.listen
            && let Err(error) = service.listen(address).await
        {
            service.close().await;
            return Err(meta(error));
        }
        service.start();
        Ok(())
    }
}
#[derive(Serialize)]
enum Never {}
fn api_error(error: AdmissionError) -> ApiError {
    match error {
        AdmissionError::Capacity => ApiError::Capacity,
        AdmissionError::Unsupported
        | AdmissionError::NotFound
        | AdmissionError::Unavailable
        | AdmissionError::Corrupt => ApiError::Unavailable,
        AdmissionError::OutcomeUnknown => ApiError::OutcomeUnknown,
        AdmissionError::Conflict => {
            ApiError::Invalid("deploy-check revision or identity conflict".into())
        }
        AdmissionError::Unauthorized => ApiError::Unauthorized,
        AdmissionError::Invalid(message) => ApiError::Invalid(message),
    }
}
impl DeployCheckService {
    /// # Errors
    /// Rejects invalid requests, missing caller authority or failed durable operations.
    #[expect(
        clippy::too_many_lines,
        reason = "Keep one complete ownership operation or acceptance scenario together"
    )]
    pub async fn api(
        self: &Arc<Self>,
        origin: CallOrigin,
        request: Request,
        explorer: Option<Arc<GoalExplorer>>,
    ) -> rsi_api_protocol::Result<Value> {
        request.validate()?;
        if self.stop.is_cancelled() {
            return Err(ApiError::ShuttingDown);
        }
        match request {
            Request::Status => {
                let catalog = if matches!(origin, CallOrigin::Local) {
                    if let Some(explorer) = explorer {
                        explorer
                            .pin()
                            .await
                            .ok()
                            .map(|p| p.source_digest().to_owned())
                    } else {
                        None
                    }
                } else {
                    None
                };
                Ok(json!({"readiness":self.readiness(),"catalog_digest":catalog}))
            }
            Request::Diagnostics => {
                local(&origin)?;
                let (legacy_status, legacy_accounts) =
                    match self.inspect_orphaned_legacy_credentials().await {
                        Ok(accounts) => ("ok", Some(accounts)),
                        Err(()) => ("unavailable", None),
                    };
                Ok(json!({
                    "browser": self.browser.as_ref().map(|b| b.diagnostic()),
                    "storage_available": self.ledger.available(),
                    "intake": self.policy.intake_diagnostics(),
                    "orphaned_legacy_credentials_status": legacy_status,
                    "orphaned_legacy_credentials": legacy_accounts.unwrap_or_default(),
                }))
            }
            Request::Policy => {
                local(&origin)?;
                serde_json::to_value(self.policy.snapshot().map_err(api_error)?.as_ref())
                    .map_err(|e| ApiError::Invalid(e.to_string()))
            }
            Request::SetPolicy {
                expected_revision,
                policy,
            } => {
                local(&origin)?;
                let policy: Policy =
                    serde_json::from_value(policy).map_err(|e| ApiError::Invalid(e.to_string()))?;
                let owner = self.policy.clone();
                let expected = decimal(&expected_revision)?;
                let policy = self
                    .tasks
                    .spawn_blocking(move || owner.update(expected, policy))
                    .await
                    .map_err(|_| ApiError::OutcomeUnknown)?
                    .map_err(api_error)?;
                self.revoke_disabled().await;
                Ok(json!({"revision":policy.revision.to_string()}))
            }
            Request::List {
                after,
                watermark,
                limit,
            } => {
                let cut = decimal(&after)?;
                let mark = watermark.as_deref().map(decimal).transpose()?;
                let (rows, watermark, more) = self
                    .ledger
                    .run(move |ledger| ledger.list_with_sources(cut, mark, usize::from(limit)))
                    .await
                    .map_err(api_error)?;
                let next = rows.last().map_or(after, |(a, _)| a.id.to_string());
                let mut entries = vec![];
                let mut leases = vec![];
                for (a, source) in rows {
                    let lease = match self.policy.permits(&origin, &source, &a.rule.id, "view") {
                        Ok(lease) => lease,
                        Err(AdmissionError::Unauthorized | AdmissionError::NotFound) => continue,
                        Err(error) => return Err(api_error(error)),
                    };
                    {
                        leases.push(lease);
                        entries.push(json!({"id":a.id.to_string(),"task_id":a.task_id.to_string(),"source":source,"rule":a.rule.id,"rule_revision":a.rule.revision.to_string(),"state":a.state,"exploration":a.exploration,"url":a.deployment.url,"sha":a.deployment.sha,"environment":a.deployment.environment,"created_ms":a.created_ms.to_string(),"verdict":a.result.as_ref().map(|r|&r.outcome),"session_id":a.session_id}));
                    }
                }
                if leases
                    .iter()
                    .any(tokio_util::sync::CancellationToken::is_cancelled)
                    || matches!(&origin,CallOrigin::Device(d)if d.revoked.is_cancelled())
                {
                    return Err(ApiError::Unauthorized);
                }
                Ok(
                    json!({"entries":entries,"after":next,"watermark":watermark.to_string(),"more":more}),
                )
            }
            request => {
                let (id, operation) = match &request {
                    Request::Get { id } | Request::Artifact { id, .. } => (id, "view"),
                    Request::Cancel { id, .. } => (id, "cancel"),
                    Request::Resume { id, .. } => (id, "resume"),
                    _ => unreachable!(),
                };
                let id = decimal(id)?;
                let (attempt, source) = self
                    .ledger
                    .run(move |ledger| ledger.get_with_source(id))
                    .await
                    .map_err(api_error)?;
                let lease = self
                    .policy
                    .permits(&origin, &source, &attempt.rule.id, operation)
                    .map_err(api_error)?;
                let reply = match request {
                    Request::Get { .. } => {
                        let current_policy = self.policy.snapshot().map_err(api_error)?;
                        let current_rule = current_policy.rule(&source, &attempt.rule.id);
                        let terminal = !attempt.work_pending();
                        let mut value = serde_json::to_value(&attempt)
                            .map_err(|e| ApiError::Invalid(e.to_string()))?;
                        value["id"] = json!(attempt.id.to_string());
                        value["task_id"] = json!(attempt.task_id.to_string());
                        value["created_ms"] = json!(attempt.created_ms.to_string());
                        value["current_rule_revision"] =
                            json!(current_rule.map(|r| r.revision.to_string()));
                        value["may_cancel"] = json!(
                            !terminal
                                && self
                                    .policy
                                    .permits(&origin, &source, &attempt.rule.id, "cancel")
                                    .is_ok()
                        );
                        value["may_resume"] = json!(
                            terminal
                                && current_rule.is_some_and(|r| r.enabled)
                                && self
                                    .policy
                                    .permits(&origin, &source, &attempt.rule.id, "resume")
                                    .is_ok()
                        );
                        value
                    }
                    Request::Artifact { ordinal, .. } => {
                        json!({"png":STANDARD.encode(self.ledger.run(move |ledger| ledger.artifact(id,ordinal)).await.map_err(api_error)?)})
                    }
                    Request::Cancel { request_id, .. } => {
                        let request_id = principal_request(&origin, &request_id);
                        let a = self.cancel(id, &request_id).await.map_err(api_error)?;
                        json!({"id":a.id.to_string(),"state":a.state})
                    }
                    Request::Resume {
                        request_id,
                        rule_revision,
                        ..
                    } => {
                        let request_id = principal_request(&origin, &request_id);
                        let policy = self.policy.snapshot().map_err(api_error)?;
                        let rule = policy
                            .rule(&source, &attempt.rule.id)
                            .ok_or(ApiError::Unavailable)?;
                        if !rule.enabled {
                            return Err(ApiError::Invalid("current rule is disabled".into()));
                        }
                        if rule.revision != decimal(&rule_revision)? {
                            return Err(ApiError::Invalid("current rule revision required".into()));
                        }
                        {
                            let rule = rule.clone();
                            let a = self
                                .ledger
                                .run(move |ledger| ledger.resume(id, &request_id, rule))
                                .await
                                .map_err(api_error)?;
                            json!({"id":a.id.to_string(),"state":a.state})
                        }
                    }
                    _ => unreachable!(),
                };
                if operation == "view" {
                    authorize_read_return(&origin, &lease)?;
                }
                Ok(reply)
            }
        }
    }
}
fn local(origin: &CallOrigin) -> rsi_api_protocol::Result<()> {
    if matches!(origin, CallOrigin::Local) {
        Ok(())
    } else {
        Err(ApiError::Unauthorized)
    }
}
fn authorize_read_return(
    origin: &CallOrigin,
    lease: &tokio_util::sync::CancellationToken,
) -> rsi_api_protocol::Result<()> {
    if lease.is_cancelled() || matches!(origin, CallOrigin::Device(d) if d.revoked.is_cancelled()) {
        return Err(ApiError::Unauthorized);
    }
    Ok(())
}

fn principal_request(origin: &CallOrigin, request: &str) -> String {
    let principal = match origin {
        CallOrigin::Local => "local".to_owned(),
        CallOrigin::Device(device) => format!("device:{}", device.id.as_str()),
        CallOrigin::Ingress(ingress) => ingress.provenance_label(),
    };
    hex::encode(Sha256::digest(format!("{principal}:{request}")))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn return_of_protected_evidence_requires_both_transport_and_policy_to_remain_live() {
        let revoked = tokio_util::sync::CancellationToken::new();
        let origin = CallOrigin::Device(rsi_api_protocol::AuthenticatedDevice {
            id: rsi_api_protocol::DeviceId::from_bytes([9; 16]),
            revoked: revoked.clone(),
        });
        let grant = tokio_util::sync::CancellationToken::new();
        authorize_read_return(&origin, &grant).unwrap();
        revoked.cancel();
        assert!(!grant.is_cancelled());
        assert!(matches!(
            authorize_read_return(&origin, &grant),
            Err(ApiError::Unauthorized)
        ));
        grant.cancel();
        assert!(matches!(
            authorize_read_return(&CallOrigin::Local, &grant),
            Err(ApiError::Unauthorized)
        ));
    }
}

#[cfg(test)]
mod preparation_tests {
    use super::*;

    #[test]
    fn malformed_configuration_precedes_platform_admission_without_io() {
        let root = tempfile::tempdir().unwrap();
        std::fs::write(root.path().join("sentinel"), b"retained").unwrap();
        let valid = json!({"directory": root.path().join("missing/deploy-check")});
        let source = json!({"id":"github","credential":{"owner":"rsi.deploy-check","slot":"github"}});
        let mut invalid = vec![Value::Null, json!({}), json!({"directory":"relative"})];
        for (field, value) in [
            ("directory", json!("")),
            ("listen", json!("192.0.2.1:8080")),
            ("sources", json!(vec![source.clone(); 17])),
            ("sources", json!([source.clone(), source.clone()])),
            (
                "sources",
                json!([{"id":"invalid/id","credential":source["credential"]}]),
            ),
            (
                "sources",
                json!([{"id":"github","credential":{"owner":"rsi.other","slot":"github"}}]),
            ),
            (
                "sources",
                json!([{"id":"github","credential":{"owner":"rsi.automation","slot":"github"}}]),
            ),
            (
                "sources",
                json!([{"id":"github","credential":{"owner":"rsi.deploy-check","slot":""}}]),
            ),
            (
                "runtime",
                json!({"node":"relative","chromium_directory":root.path(),"package_directory":root.path(),"systemd_run":root.path(),"user_runtime_directory":root.path(),"artifact_digest":"a".repeat(64)}),
            ),
            ("unknown", json!(true)),
        ] {
            let mut config = valid.clone();
            config[field] = value;
            invalid.push(config);
        }
        let factory = DeployCheckFactory::default();
        for config in invalid {
            assert!(
                matches!(factory.prepare(&config), Err(MetaError::InvalidInput(_))),
                "static invalid configuration: {config}"
            );
        }
        let result = factory.prepare(&valid);
        if cfg!(unix) {
            result.unwrap();
        } else {
            assert!(matches!(result, Err(MetaError::Activation(_))));
        }
        assert_eq!(std::fs::read_dir(root.path()).unwrap().count(), 1);
        assert_eq!(
            std::fs::read(root.path().join("sentinel")).unwrap(),
            b"retained"
        );
    }

    #[tokio::test]
    async fn on_demand_legacy_credential_diagnostics_reflect_live_changes_and_unavailable_status() {
        use rsi_credentials_protocol::{
            CredentialAvailability, CredentialRef, CredentialSource, CredentialStatus,
            CredentialStoreFailure, CredentialsError, CredentialsStatus,
        };
        use std::collections::BTreeSet;
        use std::sync::Mutex;

        #[derive(Debug)]
        struct MockStatus {
            present: Mutex<BTreeSet<String>>,
            unavailable: std::sync::atomic::AtomicBool,
        }
        #[async_trait]
        impl CredentialsStatus for MockStatus {
            async fn status(
                &self,
                reference: &CredentialRef,
            ) -> Result<CredentialStatus, CredentialsError> {
                if self.unavailable.load(std::sync::atomic::Ordering::SeqCst) {
                    return Ok(CredentialStatus {
                        availability: CredentialAvailability::Unavailable {
                            reason: CredentialStoreFailure::Permissions,
                        },
                        editable: false,
                        store_path: None,
                    });
                }
                let ok = self.present.lock().unwrap().contains(&reference.account());
                Ok(CredentialStatus {
                    availability: if ok {
                        CredentialAvailability::Configured {
                            source: CredentialSource::File,
                        }
                    } else {
                        CredentialAvailability::Missing
                    },
                    editable: true,
                    store_path: None,
                })
            }
        }

        let dir = tempfile::tempdir().unwrap();
        let ledger = Ledger::open(&dir.path().join("ledger"), now()).unwrap();
        let policy = Arc::new(PolicyOwner::open(dir.path().join("policy")).unwrap());
        let status = Arc::new(MockStatus {
            present: Mutex::new(BTreeSet::from(["rsi.automation/github".into()])),
            unavailable: std::sync::atomic::AtomicBool::new(false),
        });
        let service = DeployCheckService::with_credential_diagnostics(
            ledger,
            policy,
            None,
            BTreeMap::new(),
            vec!["github".into(), "other".into()],
            Some(status.clone()),
            None,
        );

        assert_eq!(
            service.inspect_orphaned_legacy_credentials().await,
            Ok(vec!["rsi.automation/github".to_owned()])
        );
        // Cleanup while running is reflected immediately on the next Diagnostics read.
        status.present.lock().unwrap().clear();
        assert_eq!(
            service.inspect_orphaned_legacy_credentials().await,
            Ok(vec![])
        );
        // Unavailable backend status is distinct from empty.
        status
            .unavailable
            .store(true, std::sync::atomic::Ordering::SeqCst);
        assert_eq!(service.inspect_orphaned_legacy_credentials().await, Err(()));
    }
}
