use super::{
    Arc, BTreeMap, ContributionId, ContributionResult, PromptContext, PromptInput, PromptRegistry,
    PromptRegistryContract, PromptSection, PromptText, TextDeclaration, TextProvider, async_trait,
    render,
};
use rsi_agent_composition_protocol::{AgentPromptScopeContract, PromptAssemblerContract};
use rsi_meta::{
    ActivationPlan, ConfigValue, LocalService, MetaError, PluginFactory, PreparedActivation,
};
use serde::Deserialize;

/// Ordinary Agent-only prompt plugin. No process or Store owner is created.
#[derive(Debug, Default)]
pub struct PromptAssemblyFactory;

#[derive(Debug, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct Config {
    sections: Vec<SectionConfig>,
    contexts: Vec<ContextConfig>,
    variables: BTreeMap<String, String>,
    include_runtime_context: bool,
    workspace_context: bool,
    #[serde(deserialize_with = "deserialize_order")]
    tool_order: BTreeMap<String, usize>,
}
fn deserialize_order<'de, D: serde::Deserializer<'de>>(
    de: D,
) -> Result<BTreeMap<String, usize>, D::Error> {
    render::positions(Option::<Vec<String>>::deserialize(de)?).map_err(serde::de::Error::custom)
}

impl Config {
    fn retained_bytes(&self) -> usize {
        let declarations = self
            .sections
            .iter()
            .map(|row| &row.declaration)
            .chain(self.contexts.iter().map(|row| &row.declaration));
        size_of::<Self>()
            + self.sections.capacity() * size_of::<SectionConfig>()
            + self.contexts.capacity() * size_of::<ContextConfig>()
            + declarations
                .map(|item| item.name.as_str().len() + item.text.capacity())
                .sum::<usize>()
            + self.variables.len() * size_of::<(String, String)>()
            + self
                .variables
                .iter()
                .map(|(name, value)| name.capacity() + value.capacity())
                .sum::<usize>()
            + self.tool_order.len() * size_of::<(String, usize)>()
            + self.tool_order.keys().map(String::capacity).sum::<usize>()
    }
}

impl Default for Config {
    fn default() -> Self {
        Self {
            sections: vec![],
            contexts: vec![],
            variables: BTreeMap::new(),
            include_runtime_context: true,
            workspace_context: true,
            tool_order: BTreeMap::new(),
        }
    }
}

#[derive(Debug, Deserialize)]
struct TextConfig {
    name: ContributionId,
    order: f64,
    text: String,
    #[serde(default = "enabled")]
    interpolate: bool,
}
const fn enabled() -> bool {
    true
}
impl From<TextConfig> for TextDeclaration {
    fn from(config: TextConfig) -> Self {
        Self {
            name: config.name,
            order: config.order,
            text: PromptText::Literal(config.text.into()),
            interpolate: config.interpolate,
        }
    }
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct SectionConfig {
    #[serde(flatten)]
    declaration: TextConfig,
    #[serde(default)]
    complete: bool,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct ContextConfig {
    #[serde(flatten)]
    declaration: TextConfig,
    #[serde(default)]
    required: bool,
}

#[derive(Debug)]
struct WorkingDirectory;
impl TextProvider for WorkingDirectory {
    fn resolve(&self, input: &PromptInput<'_>) -> ContributionResult<Option<String>> {
        let mut text = format!("Working directory: {}", input.cwd);
        if !input.workspace_roots.is_empty() {
            text.push_str("\nOther directories of this session: ");
            text.push_str(
                &serde_json::to_string(input.workspace_roots).map_err(|error| {
                    rsi_agent_composition_protocol::ContributionError::Invalid(error.to_string())
                })?,
            );
            text.push('.');
        }
        Ok(Some(text))
    }
}

fn activation(error: impl std::fmt::Display) -> MetaError {
    MetaError::Activation(error.to_string())
}

#[async_trait]
impl PluginFactory for PromptAssemblyFactory {
    fn prepare(&self, desired: &ConfigValue) -> rsi_meta::Result<PreparedActivation> {
        let config: Config = if desired.is_null() {
            Config::default()
        } else {
            Config::deserialize(desired)
                .map_err(|error| MetaError::InvalidInput(error.to_string()))?
        };
        let bytes = config.retained_bytes();
        Ok(PreparedActivation::unchanged_with_state(config, bytes)
            .requiring_local::<AgentPromptScopeContract>())
    }

    async fn activate(&self, mut plan: ActivationPlan) -> rsi_meta::Result<()> {
        let config = plan.take_state::<Config>()?;
        let scope = plan.local::<AgentPromptScopeContract>()?;
        let registry = Arc::new(PromptRegistry::with_validated_order(
            scope.root.clone(),
            plan.context().runtime().limits().topology.maximum_fibers,
            config.tool_order,
        ));
        let owner = plan.context();
        let mut registrations = Vec::new();
        for section in config.sections {
            registrations.push(
                registry
                    .section(
                        owner,
                        PromptSection {
                            declaration: section.declaration.into(),
                            complete: section.complete,
                        },
                    )
                    .await
                    .map_err(activation)?,
            );
        }
        for context in config.contexts {
            registrations.push(
                registry
                    .context(
                        owner,
                        PromptContext {
                            declaration: context.declaration.into(),
                            required: context.required,
                        },
                    )
                    .await
                    .map_err(activation)?,
            );
        }
        for (name, text) in config.variables {
            registrations.push(
                registry
                    .variable(owner, name, PromptText::Literal(text.into()))
                    .await
                    .map_err(activation)?,
            );
        }
        if !config.include_runtime_context {
            registrations.push(
                registry
                    .suppress_runtime_context(owner)
                    .await
                    .map_err(activation)?,
            );
        }
        if config.workspace_context {
            registrations.push(
                registry
                    .context(
                        owner,
                        PromptContext {
                            declaration: TextDeclaration {
                                name: ContributionId::new("rsi.working-directory")
                                    .expect("static name"),
                                order: 100.0,
                                text: PromptText::Provider(Arc::new(WorkingDirectory)),
                                interpolate: false,
                            },
                            required: true,
                        },
                    )
                    .await
                    .map_err(activation)?,
            );
        }
        plan.provide_locals([
            LocalService::new::<PromptRegistryContract>(registry.clone()),
            LocalService::new::<PromptAssemblerContract>(registry),
        ])?;
        plan.defer(
            "withdraw native prompt services",
            Box::new(move || {
                Box::pin(async move {
                    drop(registrations);
                    Ok(())
                })
            }),
        )
    }
}
