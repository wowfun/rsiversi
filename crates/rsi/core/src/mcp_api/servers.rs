//! The authenticated Host owns launch authority. Credentials and Settings publish independently.
use super::{Empty, Never, meta, scan};
use rsi_api_protocol::{
    ApiError, ApiRegistrar, ApiRegistration, DeviceAdministrationContract, Result, json_handler,
};
use rsi_configuration_access::ConfigurationAccess;
use rsi_configuration_api::{
    McpChange, McpConvergence, McpOperation, McpProbe, McpProbeResult, McpSave, McpSaveReceipt,
    McpSecret, McpServers,
};
use rsi_credentials_protocol::{
    CredentialRef, CredentialsAdmin, CredentialsAdminContract, CredentialsError, SecretValue,
};
use rsi_mcp::{
    EnvironmentValue, McpConfig, McpError, McpOwner, Refresh, ServerConfig, TransportConfig,
};
use rsi_meta::ActivationPlan;
use rsi_settings_protocol::{SettingsError, SettingsVersion};
use std::{collections::BTreeMap, sync::Arc};
use tokio_util::sync::CancellationToken;

type Stage = Vec<(CredentialRef, SecretValue)>;

fn changed() -> ApiError {
    ApiError::Invalid("MCP settings changed. Reload before editing.".into())
}

fn project(
    owner: &McpOwner,
    version: SettingsVersion,
    mut config: McpConfig,
    can_manage_stdio: bool,
) -> McpServers {
    if !can_manage_stdio {
        config.servers.retain(http);
    }
    McpServers {
        status: owner.observation(Some(&version)),
        version,
        can_manage_stdio,
        servers: config.servers,
    }
}

fn http(server: &ServerConfig) -> bool {
    matches!(server.transport, TransportConfig::StreamableHttp { .. })
}

fn fresh() -> Result<CredentialRef> {
    let mut bytes = [0; 16];
    getrandom::fill(&mut bytes).map_err(|_| ApiError::Unavailable)?;
    CredentialRef::new(
        rsi_mcp::CREDENTIAL_OWNER,
        format!("managed-{}", hex::encode(bytes)),
    )
    .map_err(|_| ApiError::Unavailable)
}

fn prepare_http(
    server: &mut ServerConfig,
    current: Option<&ServerConfig>,
    mut secrets: BTreeMap<String, McpSecret>,
    staged: &mut Stage,
) -> Result<()> {
    let TransportConfig::StreamableHttp {
        url,
        credential,
        oauth,
    } = &mut server.transport
    else {
        unreachable!()
    };
    let token = secrets.remove("bearer");
    if !secrets.is_empty() {
        return Err(ApiError::Invalid(
            "HTTP servers accept only a bearer token.".into(),
        ));
    }
    if let Some(McpSecret(secret)) = token {
        let reference = fresh()?;
        *credential = Some(reference.clone());
        staged.push((reference, secret));
    } else if credential.is_some() {
        if !matches!(current.map(|s|&s.transport),Some(TransportConfig::StreamableHttp{url:old_url,credential:old,oauth:old_oauth}) if old == credential && old_url == url && old_oauth == oauth)
        {
            return Err(ApiError::Unauthorized);
        }
    } else if oauth.is_some() {
        *credential = Some(fresh()?);
    }
    Ok(())
}

fn prepare_stdio(
    server: &mut ServerConfig,
    current: Option<&ServerConfig>,
    secrets: BTreeMap<String, McpSecret>,
    staged: &mut Stage,
    confirmed: bool,
) -> Result<()> {
    let TransportConfig::Stdio {
        program,
        cwd,
        arguments,
        environment,
    } = &mut server.transport
    else {
        unreachable!()
    };
    let previous = current.and_then(|s| match &s.transport {
        TransportConfig::Stdio {
            program: p,
            cwd: c,
            arguments: a,
            environment: old,
        } if program == p && cwd == c && arguments == a => Some(old),
        _ => None,
    });
    for (name, value) in environment.iter() {
        if matches!(value, EnvironmentValue::Credential { .. })
            && !secrets.contains_key(name)
            && previous.and_then(|pairs| pairs.get(name)) != Some(value)
        {
            return Err(ApiError::Unauthorized);
        }
    }
    for (name, McpSecret(secret)) in secrets {
        let reference = fresh()?;
        environment.insert(
            name,
            EnvironmentValue::Credential {
                reference: reference.clone(),
            },
        );
        staged.push((reference, secret));
    }
    if server.enabled
        && !confirmed
        && !current.is_some_and(|old| old.enabled && old.transport == server.transport)
    {
        return Err(ApiError::Invalid(
            "Confirm the local MCP command before enabling it.".into(),
        ));
    }
    Ok(())
}

struct Edit {
    verify: Option<String>,
    staged: Stage,
    previous: Option<ServerConfig>,
}

fn edit(config: &mut McpConfig, change: McpChange, can_manage_stdio: bool) -> Result<Edit> {
    let mut previous = None;
    let mut staged = Vec::new();
    let verify = match change {
        McpChange::Upsert {
            mut server,
            secrets,
            confirm_stdio,
        } => {
            let stored = config.servers.iter_mut().find(|row| row.id == server.id);
            let current = stored.as_deref();
            if !can_manage_stdio && (!http(&server) || current.is_some_and(|old| !http(old))) {
                return Err(ApiError::Unauthorized);
            }
            match server.transport {
                TransportConfig::StreamableHttp { .. } => {
                    prepare_http(&mut server, current, secrets, &mut staged)?;
                }
                TransportConfig::Stdio { .. } => {
                    prepare_stdio(&mut server, current, secrets, &mut staged, confirm_stdio)?;
                }
                TransportConfig::SshStdio(_) => return Err(ApiError::Unauthorized),
            }
            let verify = server.enabled.then(|| server.id.clone());
            if let Some(old) = stored {
                previous = Some(std::mem::replace(old, server));
            } else {
                config.servers.push(server);
            }
            verify
        }
        McpChange::Remove { id } => {
            let index = config
                .servers
                .iter()
                .position(|s| s.id == id)
                .ok_or_else(changed)?;
            if !can_manage_stdio && !http(&config.servers[index]) {
                return Err(ApiError::Unauthorized);
            }
            previous = Some(config.servers.remove(index));
            None
        }
        McpChange::Import { servers } => {
            if !can_manage_stdio {
                return Err(ApiError::Unauthorized);
            }
            if servers.is_empty()
                || servers.iter().any(|s| {
                    s.enabled
                        || s.resource_templates
                        || !s.tools.is_empty()
                        || match &s.transport {
                            TransportConfig::StreamableHttp {
                                credential, oauth, ..
                            } => credential.is_some() || oauth.is_some(),
                            TransportConfig::Stdio { environment, .. } => !environment.is_empty(),
                            TransportConfig::SshStdio(_) => true,
                        }
                })
            {
                return Err(ApiError::Invalid(
                    "Imports require disabled servers without authentication.".into(),
                ));
            }
            config.servers.extend(servers);
            None
        }
    };
    // Settings validates every write. Only secret staging precedes that boundary.
    if !staged.is_empty() {
        config.validate().map_err(ApiError::Invalid)?;
    }
    Ok(Edit {
        verify,
        staged,
        previous,
    })
}

async fn discard(admin: &dyn CredentialsAdmin, staged: &[CredentialRef]) -> Result<()> {
    let mut outcome = Ok(());
    for reference in staged {
        if admin.unset(reference).await.is_err() {
            outcome = Err(ApiError::OutcomeUnknown);
        }
    }
    outcome
}

async fn publish(
    admin: &dyn CredentialsAdmin,
    staged: Stage,
    commit: impl Future<Output = std::result::Result<(SettingsVersion, McpConfig), SettingsError>>,
) -> Result<(SettingsVersion, McpConfig)> {
    let mut stored = Vec::with_capacity(staged.len());
    for (reference, secret) in staged {
        if let Err(error) = admin.set(&reference, secret).await {
            if error == CredentialsError::OutcomeUnknown {
                stored.push(reference);
            }
            discard(admin, &stored).await?;
            return Err(match error {
                CredentialsError::Store(
                    rsi_credentials_protocol::CredentialStoreFailure::LockTimeout,
                ) => ApiError::Capacity,
                CredentialsError::OutcomeUnknown => ApiError::OutcomeUnknown,
                _ => ApiError::Unavailable,
            });
        }
        stored.push(reference);
    }
    match commit.await {
        Ok(saved) => Ok(saved),
        // The visible settings may refer to the new keys. Never delete or replay an uncertain publication.
        Err(SettingsError::OutcomeUnknown(_)) => Err(ApiError::OutcomeUnknown),
        Err(error) => {
            discard(admin, &stored).await?;
            Err(match error {
                SettingsError::Conflict { .. }
                | SettingsError::StaleRegistration(_)
                | SettingsError::ConcurrentDocumentChange => changed(),
                SettingsError::InvalidInput(message) => ApiError::Invalid(message),
                _ => ApiError::Unavailable,
            })
        }
    }
}

async fn save(
    owner: &McpOwner,
    admin: &dyn CredentialsAdmin,
    request: McpSave,
    can_manage_stdio: bool,
) -> Result<McpSaveReceipt> {
    let (version, mut config) = owner.saved().await.map_err(|_| ApiError::Unavailable)?;
    if version != request.expected {
        return Err(changed());
    }
    let Edit {
        verify,
        staged,
        previous,
    } = edit(&mut config, request.change, can_manage_stdio)?;
    let (version, config) = publish(admin, staged, owner.save(&version, config)).await?;
    let credentials_retained = if let Some(previous) = previous {
        let retired = owner.retired_credentials(&previous, &config);
        discard(admin, &retired).await.is_err()
    } else {
        false
    };
    let outcome = owner
        .refresh(
            Refresh::Saved {
                version: &version,
                server: verify.as_deref(),
            },
            CancellationToken::new(),
        )
        .await;
    let convergence = match outcome {
        Ok(()) => McpConvergence::Applied,
        Err(McpError::Busy | McpError::CatalogChanged) => McpConvergence::PendingReload,
        Err(error) => McpConvergence::Failed { error },
    };
    Ok(McpSaveReceipt {
        saved: project(owner, version, config, can_manage_stdio),
        convergence,
        credentials_retained,
    })
}

async fn probe(
    owner: &McpOwner,
    request: McpProbe,
    can_manage_stdio: bool,
    stop: CancellationToken,
) -> Result<McpProbeResult> {
    let (version, config) = owner.saved().await.map_err(|_| ApiError::Unavailable)?;
    let server = config
        .servers
        .into_iter()
        .find(|s| s.id == request.id)
        .ok_or(ApiError::Unauthorized)?;
    if !can_manage_stdio && !http(&server) {
        return Err(ApiError::Unauthorized);
    }
    if version != request.expected || !server.enabled {
        return Err(changed());
    }
    Ok(match owner.probe(server, stop).await {
        Ok(server) => McpProbeResult::Passed { server },
        Err(error) => McpProbeResult::Failed { error },
    })
}

pub(super) fn register(
    plan: &ActivationPlan,
    owner: Arc<McpOwner>,
    grant: Arc<ConfigurationAccess>,
    registrar: &dyn ApiRegistrar,
    registrations: &mut Vec<ApiRegistration>,
) -> rsi_meta::Result<()> {
    let devices = plan.local::<DeviceAdministrationContract>()?;
    let admin = plan.local::<CredentialsAdminContract>()?;
    let slot = crate::application_services::LOCAL_WEB_SLOT;
    let read = owner.clone();
    let authority = grant.clone();
    let roles = devices.clone();
    registrations.push(
        registrar
            .register(
                McpOperation::Read.spec(),
                json_handler(move |context, _: Empty| {
                    let (owner, grant, devices) = (read.clone(), authority.clone(), roles.clone());
                    async move {
                        let _lease = grant.admit(&context.origin)?;
                        let local = devices.owns_managed_slot(slot, &context.origin)?;
                        let (version, config) =
                            owner.saved().await.map_err(|_| ApiError::Unavailable)?;
                        Ok(Ok::<_, Never>(project(&owner, version, config, local)))
                    }
                }),
            )
            .map_err(meta)?,
    );
    let authority = grant.clone();
    let roles = devices.clone();
    registrations.push(
        registrar
            .register(
                McpOperation::Scan.spec(),
                json_handler(move |context, _: Empty| {
                    let (grant, devices) = (authority.clone(), roles.clone());
                    async move {
                        if !devices.owns_managed_slot(slot, &context.origin)? {
                            return Err(ApiError::Unauthorized);
                        }
                        grant
                            .retained(&context.origin, async move {
                                let rows = tokio::task::spawn_blocking(scan::host)
                                    .await
                                    .map_err(|_| ApiError::Unavailable)?;
                                Ok(Ok::<_, Never>(rows))
                            })?
                            .await
                    }
                }),
            )
            .map_err(meta)?,
    );
    let authority = grant.clone();
    let roles = devices.clone();
    let editor = owner.clone();
    registrations.push(
        registrar
            .register(
                McpOperation::Save.spec(),
                json_handler(move |context, input: McpSave| {
                    let (owner, grant, devices, admin) = (
                        editor.clone(),
                        authority.clone(),
                        roles.clone(),
                        admin.clone(),
                    );
                    async move {
                        let local = devices.owns_managed_slot(slot, &context.origin)?;
                        grant
                            .retained(&context.origin, async move {
                                Ok(Ok::<_, Never>(
                                    save(&owner, admin.as_ref(), input, local).await?,
                                ))
                            })?
                            .await
                    }
                }),
            )
            .map_err(meta)?,
    );
    registrations.push(
        registrar
            .register(
                McpOperation::Probe.spec(),
                json_handler(move |context, input: McpProbe| {
                    let (owner, grant, devices) = (owner.clone(), grant.clone(), devices.clone());
                    async move {
                        let local = devices.owns_managed_slot(slot, &context.origin)?;
                        grant
                            .retained(&context.origin, async move {
                                Ok(Ok::<_, Never>(
                                    probe(&owner, input, local, context.retiring).await?,
                                ))
                            })?
                            .await
                    }
                }),
            )
            .map_err(meta)?,
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{collections::BTreeSet, sync::Mutex};

    #[derive(Debug, Default)]
    struct Store(Mutex<BTreeSet<CredentialRef>>);

    #[async_trait::async_trait]
    impl CredentialsAdmin for Store {
        async fn set(
            &self,
            reference: &CredentialRef,
            _: SecretValue,
        ) -> rsi_credentials_protocol::Result<()> {
            self.0.lock().unwrap().insert(reference.clone());
            Ok(())
        }
        async fn unset(&self, reference: &CredentialRef) -> rsi_credentials_protocol::Result<bool> {
            Ok(self.0.lock().unwrap().remove(reference))
        }
    }

    #[tokio::test]
    async fn rejected_or_interrupted_commit_discards_only_unpublished_credentials() {
        let store = Store::default();
        let existing = fresh().unwrap();
        store.0.lock().unwrap().insert(existing.clone());
        let secret = || SecretValue::new("private fixture").unwrap();
        for failure in [
            SettingsError::Conflict {
                expected: 1,
                actual: 2,
            },
            SettingsError::StaleRegistration("retired".into()),
            SettingsError::Io("commit interrupted".into()),
        ] {
            let first = fresh().unwrap();
            let second = fresh().unwrap();
            let result = publish(&store, vec![(first, secret()), (second, secret())], async {
                assert_eq!(store.0.lock().unwrap().len(), 3);
                Err(failure)
            })
            .await;
            assert!(result.is_err());
            assert_eq!(*store.0.lock().unwrap(), BTreeSet::from([existing.clone()]));
        }
        let possible = fresh().unwrap();
        let outcome = publish(&store, vec![(possible.clone(), secret())], async {
            Err(SettingsError::OutcomeUnknown("commit reply lost".into()))
        })
        .await;
        assert_eq!(outcome, Err(ApiError::OutcomeUnknown));
        assert!(store.0.lock().unwrap().contains(&possible));
    }

    #[test]
    fn imported_rows_cannot_launch_or_bring_ambient_credentials() {
        let mut config = McpConfig::default();
        let mut server: ServerConfig = serde_json::from_value(serde_json::json!({
            "id":"remote","enabled":true,
            "transport":{"kind":"streamable_http","url":"https://example.invalid"}
        }))
        .unwrap();
        assert!(
            edit(
                &mut config,
                McpChange::Import {
                    servers: vec![server.clone()]
                },
                true
            )
            .is_err()
        );
        server.enabled = false;
        assert!(matches!(
            edit(
                &mut config,
                McpChange::Import {
                    servers: vec![server.clone()]
                },
                false
            ),
            Err(ApiError::Unauthorized)
        ));
        let edit = edit(
            &mut config,
            McpChange::Import {
                servers: vec![server],
            },
            true,
        )
        .unwrap();
        assert!(edit.verify.is_none() && edit.staged.is_empty() && edit.previous.is_none());
        assert_eq!(config.servers.len(), 1);
    }
}
