//! Configuration-granted access to the catalog that supplies Session generations.
mod form;

use async_trait::async_trait;
use rsi_agent_composition::{
    AgentCompositionSnapshot, AgentCompositionSource, AgentCompositionSourceContract,
};
use rsi_agent_presets::{AgentPresetHealth, PresetError};
use rsi_api_protocol::{
    ApiError, ApiRegistrar, ApiRegistrarContract, ApiRegistration, OperationEffect,
    Result as ApiResult, json_handler,
};
use rsi_configuration_access::{ConfigurationAccess, ConfigurationAccessContract};
use rsi_configuration_api::PluginPresetSource;
use rsi_configuration_api::agent_presets::{
    AgentPresetDelete, AgentPresetDocument, AgentPresetDocumentError, AgentPresetDocumentRequest,
    AgentPresetEditError, AgentPresetFormat, AgentPresetList, AgentPresetPut, AgentPresetReceipt,
    AgentPresetResolution, AgentPresetResolveRequest, AgentPresetRow, AgentPresetsOperation,
    ModeVisibility, SetLegacy,
};
use rsi_meta::{ActivationPlan, ConfigValue, MetaError, PluginFactory, PreparedActivation};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::sync::Arc;
use tokio::runtime::Handle;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Empty {}
#[derive(Serialize)]
enum Never {}

fn meta(error: impl std::fmt::Display) -> MetaError {
    MetaError::Activation(error.to_string())
}

fn diagnostic(health: AgentPresetHealth) -> Option<String> {
    match health {
        AgentPresetHealth::Healthy => None,
        AgentPresetHealth::Broken { reason } => Some(reason),
    }
}

struct Routes {
    registrar: Arc<dyn ApiRegistrar>,
    grant: Arc<ConfigurationAccess>,
    source: Arc<dyn AgentCompositionSource>,
}

type Reply<T, E> = ApiResult<Result<T, E>>;

impl Routes {
    fn register<I, O, E>(
        &self,
        operation: AgentPresetsOperation,
        execute: impl Fn(&dyn AgentCompositionSource, I) -> Reply<O, E> + Clone + Send + Sync + 'static,
    ) -> rsi_meta::Result<ApiRegistration>
    where
        I: DeserializeOwned + Send + 'static,
        O: Serialize + Send + 'static,
        E: Serialize + Send + 'static,
    {
        let grant = self.grant.clone();
        let source = self.source.clone();
        let spec = operation.spec();
        let mutation = spec.effect == OperationEffect::Mutation;
        self.registrar
            .register(
                spec,
                json_handler(move |context, input| {
                    let lease = grant.admit(&context.origin);
                    let source = source.clone();
                    let execute = execute.clone();
                    async move {
                        let lease = lease?;
                        // This worker owns admission even if the response waiter is dropped.
                        tokio::task::spawn_blocking(move || {
                            let _lease = lease;
                            execute(&*source, input)
                        })
                        .await
                        .map_err(|_| ApiError::Unavailable.after_dispatch(mutation))?
                    }
                }),
            )
            .map_err(meta)
    }
}

#[derive(Debug, Default)]
pub(crate) struct AgentPresetsApiFactory;

#[async_trait]
impl PluginFactory for AgentPresetsApiFactory {
    fn prepare(&self, config: &ConfigValue) -> rsi_meta::Result<PreparedActivation> {
        if !config.is_null() {
            return Err(meta("Agent preset API configuration must be null"));
        }
        Ok(PreparedActivation::unchanged()
            .requiring_local::<ApiRegistrarContract>()
            .requiring_local::<ConfigurationAccessContract>()
            .requiring_local::<super::AgentPresetDefaultsContract>()
            .requiring_local::<AgentCompositionSourceContract>())
    }

    async fn activate(&self, plan: ActivationPlan) -> rsi_meta::Result<()> {
        use AgentPresetsOperation as Op;

        let routes = Routes {
            registrar: plan.local::<ApiRegistrarContract>()?,
            grant: plan.local::<ConfigurationAccessContract>()?,
            source: plan.local::<AgentCompositionSourceContract>()?,
        };
        let defaults = plan.local::<super::AgentPresetDefaultsContract>()?;
        let grants = routes.grant.clone();
        let legacy = defaults.clone();
        let registrations = [
            routes
                .registrar
                .register(
                    Op::SetLegacy.spec(),
                    json_handler(move |context, input: SetLegacy| {
                        let legacy = legacy.clone();
                        let grants = grants.clone();
                        async move {
                            let _lease = grants.admit(&context.origin)?;
                            grants.require_owner(&context.origin)?;
                            match legacy
                                .update_field(
                                    Some(&input.version),
                                    "legacy_enabled",
                                    input.enabled.then_some(serde_json::Value::Bool(true)),
                                    None,
                                )
                                .await
                            {
                                Ok(version) => Ok(Ok(version)),
                                Err(
                                    rsi_settings_protocol::SettingsError::Conflict { .. }
                                    | rsi_settings_protocol::SettingsError::StaleRegistration(_),
                                ) => Ok(Err(AgentPresetEditError::Conflict)),
                                Err(_) => Err(ApiError::Unavailable),
                            }
                        }
                    }),
                )
                .map_err(meta)?,
            routes.register(Op::List, move |source, _: Empty| list(source, &defaults))?,
            routes.register(Op::Resolve, resolve)?,
            routes.register(Op::Document, document)?,
            routes.register(Op::Form, |_, draft| Ok(form::project(draft)))?,
            routes.register(Op::Put, put)?,
            routes.register(Op::Delete, delete)?,
        ];
        plan.defer(
            "close Agent preset API",
            Box::new(move || {
                Box::pin(async move {
                    for registration in registrations {
                        registration.close().await;
                    }
                    Ok(())
                })
            }),
        )
    }
}

fn snapshot(source: &dyn AgentCompositionSource) -> ApiResult<Arc<AgentCompositionSnapshot>> {
    source.catalog_snapshot().map_err(|_| ApiError::Unavailable)
}

pub(crate) fn preset_source(root: rsi_agent_presets::AgentPresetSource) -> PluginPresetSource {
    match root {
        rsi_agent_presets::AgentPresetSource::System => PluginPresetSource::System,
        rsi_agent_presets::AgentPresetSource::Configured => PluginPresetSource::Configured,
        rsi_agent_presets::AgentPresetSource::User => PluginPresetSource::User,
    }
}

fn list(
    source: &dyn AgentCompositionSource,
    defaults: &super::AgentPresetDefaults,
) -> Reply<AgentPresetList, Never> {
    let snapshot = snapshot(source)?;
    let settings = defaults.scope.get().map_err(|_| ApiError::Unavailable)?;
    let version = settings.version();
    let selected = settings
        .value
        .get("default")
        .and_then(serde_json::Value::as_str)
        .filter(|id| *id != super::DEFAULT_AGENT_PRESET_ID)
        .map(rsi_agent_presets::AgentPresetId::new)
        .transpose()
        .map_err(|_| ApiError::Unavailable)?;
    let shipped = crate::composition::manifest::shipped_presets();
    let roster =
        snapshot
            .presets()
            .roster_with_selection(selected)
            .map_err(|error| match error {
                PresetError::RosterCapacity { .. } => ApiError::Capacity,
                _ => ApiError::Unavailable,
            })?;
    Ok(Ok(AgentPresetList {
        legacy_enabled: settings.value["legacy_enabled"] == true,
        default: roster.default,
        version,
        presets: roster
            .presets
            .into_iter()
            .map(|row| AgentPresetRow {
                visibility: if row.source == rsi_agent_presets::AgentPresetSource::System {
                    use crate::composition::manifest::PresetVisibility;
                    match shipped
                        .iter()
                        .find(|spec| spec.id == row.id.as_str())
                        .map(|spec| spec.visibility)
                    {
                        Some(PresetVisibility::Legacy) => ModeVisibility::Legacy,
                        Some(PresetVisibility::Hidden | PresetVisibility::Private) => {
                            ModeVisibility::Hidden
                        }
                        _ => ModeVisibility::Offered,
                    }
                } else {
                    ModeVisibility::Offered
                },
                id: row.id,
                source: preset_source(row.source),
                name: row.name,
                description: row.description,
                broken: diagnostic(row.health),
            })
            .collect(),
    }))
}

fn resolve(
    source: &dyn AgentCompositionSource,
    request: AgentPresetResolveRequest,
) -> Reply<Option<AgentPresetResolution>, Never> {
    let snapshot = snapshot(source)?;
    let catalog = snapshot.presets();
    let id = match request.id {
        Some(id) => id,
        None => Handle::current()
            .block_on(catalog.default_id())
            .map_err(|_| ApiError::Unavailable)?,
    };
    let found = catalog.health(&id).map_err(|_| ApiError::Unavailable)?;
    Ok(Ok(found.map(|health| AgentPresetResolution {
        id,
        broken: diagnostic(health),
    })))
}

fn document(
    source: &dyn AgentCompositionSource,
    request: AgentPresetDocumentRequest,
) -> Reply<AgentPresetDocument, AgentPresetDocumentError> {
    match snapshot(source)?.presets().document_if_present(&request.id) {
        Ok(Some(document)) => Ok(Ok(AgentPresetDocument {
            id: request.id,
            format: AgentPresetFormat::Toml,
            controls: if document.revision.is_some() {
                form::controls(&document.content)
            } else {
                Vec::new()
            },
            content: document.content,
            revision: document.revision,
            name: document.name,
            description: document.description,
        })),
        Ok(None) => Ok(Err(AgentPresetDocumentError::NotFound)),
        Err(PresetError::BrokenPreset { reason, .. }) => {
            Ok(Err(AgentPresetDocumentError::Broken { reason }))
        }
        Err(_) => Err(ApiError::Unavailable),
    }
}

type Change = Reply<AgentPresetReceipt, AgentPresetEditError>;

fn put(source: &dyn AgentCompositionSource, request: AgentPresetPut) -> Change {
    let snapshot = snapshot(source)?;
    let catalog = snapshot.presets();
    let handle = Handle::current();
    let (id, result) = match request {
        AgentPresetPut::Copy { source, id, name } => {
            let result = handle.block_on(catalog.copy(&source, id.clone(), name));
            (id, result)
        }
        AgentPresetPut::Edit {
            id,
            expected,
            draft,
        } => {
            let content = match form::proposal(draft) {
                Ok(content) => content,
                Err(error) => return Ok(Err(error)),
            };
            let result = handle.block_on(catalog.replace_document(&id, &expected, &content));
            (id, result)
        }
    };
    receipt(id, result)
}

fn delete(source: &dyn AgentCompositionSource, request: AgentPresetDelete) -> Change {
    let snapshot = snapshot(source)?;
    let result = Handle::current().block_on(
        snapshot
            .presets()
            .delete_document(&request.id, &request.expected),
    );
    receipt(request.id, result)
}

fn receipt(id: rsi_agent_presets::AgentPresetId, result: rsi_agent_presets::Result<()>) -> Change {
    use AgentPresetEditError as Edit;
    Ok(match result {
        Ok(()) => Ok(AgentPresetReceipt { id }),
        Err(PresetError::RevisionConflict) => Err(Edit::Conflict),
        Err(PresetError::PresetNotFound { .. }) => Err(Edit::NotFound),
        Err(PresetError::PresetExists { .. }) => Err(Edit::Exists),
        Err(
            PresetError::NoUserRoot
            | PresetError::ReadOnlyPreset { .. }
            | PresetError::BaseDefaultPreset { .. },
        ) => Err(Edit::ReadOnly),
        Err(PresetError::CopyLimit { .. } | PresetError::UnsafeEntry { .. }) => {
            Err(Edit::CannotCopy)
        }
        Err(PresetError::BrokenPreset { reason, .. }) => Err(Edit::Invalid { reason }),
        Err(PresetError::Io { .. }) => return Err(ApiError::OutcomeUnknown),
        Err(_) => return Err(ApiError::Unavailable),
    })
}
