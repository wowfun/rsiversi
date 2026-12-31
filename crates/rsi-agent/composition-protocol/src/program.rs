//! Model declarations and dispatcher handles from the same sealed Tool runtime.
use crate::AgentCompositionPin;
use rsi_tools_protocol::{Result, ToolDefinition, ToolError, ToolProgramRole};
use serde_json::Value;
use std::sync::{Arc, OnceLock};

pub(super) type Sdk = Arc<OnceLock<Result<Program>>>;

pub(super) struct Program {
    coordinator: ToolDefinition,
    bindings: Arc<[ToolDefinition]>,
}

/// The exact Step filter and routing applied to both request and response.
#[derive(Debug)]
pub struct EffectiveStepCatalog {
    names: Option<Arc<[String]>>,
    /// Callable Tools require a program coordinator in this Step.
    pub sdk_only: bool,
}

impl EffectiveStepCatalog {
    /// Tests the Step filter independently of Tool registration and routing.
    pub fn admits(&self, name: &str) -> bool {
        selected(self.names.as_deref(), name)
    }

    /// Returns the index of a named Tool in the Step filter, if there is one.
    pub fn position(&self, name: &str) -> Option<usize> {
        position(self.names.as_deref()?, name)
    }
}

fn position(names: &[String], name: &str) -> Option<usize> {
    names.binary_search_by(|item| item.as_str().cmp(name)).ok()
}

fn selected(names: Option<&[String]>, name: &str) -> bool {
    names.is_none_or(|names| position(names, name).is_some())
}

impl AgentCompositionPin {
    /// Whether this Step routes Callable Tools through the coordinator.
    /// Only Step filters and delegation may promote a Callable. An
    /// application reservation cannot expose the underlying bindings.
    pub fn uses_sdk_bindings(&self, names: Option<&[String]>) -> bool {
        self.selected_sdk(names).is_some()
    }

    fn selected_sdk(&self, names: Option<&[String]>) -> Option<&Sdk> {
        self.binding.sdk_bindings.as_ref().filter(|_| {
            selected(names, "run_code")
                || self.binding.tools.program_role("run_code") != Some(ToolProgramRole::Coordinator)
        })
    }

    /// Projects model definitions and response admission from the same
    /// sorted Step names. An absent filter keeps all registered names.
    ///
    /// # Errors
    /// Rejects catalogs or combined schemas that exceed their admission limits.
    pub fn model_tools(
        &self,
        names: Option<Arc<[String]>>,
    ) -> Result<(Vec<ToolDefinition>, EffectiveStepCatalog)> {
        let sdk = self.selected_sdk(names.as_deref());
        let selection = EffectiveStepCatalog {
            names,
            sdk_only: sdk.is_some(),
        };
        let names = selection.names.as_deref();
        if names.is_some_and(<[_]>::is_empty) {
            return Ok((Vec::new(), selection));
        }
        self.validate_tool_catalog()
            .map_err(|error| ToolError::InvalidInput(error.to_string()))?;
        let mut visible = Vec::new();
        let mut complete = true;
        self.binding.tools.visit_definitions(&mut |tool| {
            if selection.sdk_only && tool.program_role() == ToolProgramRole::Callable {
                complete = complete && selected(names, tool.name());
            } else if selected(names, tool.name()) {
                visible.push(tool.clone());
            }
        });
        if let Some(slot) = sdk
            && let Some(coordinator) = visible.iter_mut().find(|tool| {
                tool.name() == "run_code" && tool.program_role() == ToolProgramRole::Coordinator
            })
        {
            *coordinator = if complete {
                let program = slot.get_or_init(|| {
                    let bindings = self.select_bindings(None);
                    Ok(Program {
                        coordinator: project(coordinator, &bindings)?,
                        bindings,
                    })
                });
                program.as_ref().map_err(Clone::clone)?.coordinator.clone()
            } else {
                project(coordinator, &self.select_bindings(names))?
            };
        }
        Ok((visible, selection))
    }

    /// Returns only the Callable definitions selected by this exact Step.
    pub fn program_bindings(&self, names: Option<&[String]>) -> Arc<[ToolDefinition]> {
        if let Some(Ok(program)) = self.binding.sdk_bindings.as_deref().and_then(OnceLock::get)
            && (names.is_none()
                || program
                    .bindings
                    .iter()
                    .all(|tool| selected(names, tool.name())))
        {
            return Arc::clone(&program.bindings);
        }
        self.select_bindings(names)
    }

    fn select_bindings(&self, names: Option<&[String]>) -> Arc<[ToolDefinition]> {
        let mut bindings = Vec::new();
        self.binding.tools.visit_definitions(&mut |tool| {
            if tool.program_role() == ToolProgramRole::Callable && selected(names, tool.name()) {
                bindings.push(tool.clone());
            }
        });
        bindings.into()
    }
}

fn project(coordinator: &ToolDefinition, tools: &[ToolDefinition]) -> Result<ToolDefinition> {
    if tools.is_empty() {
        return Ok(coordinator.clone());
    }
    let mut bindings = serde_json::Map::new();
    for tool in tools {
        let mut arguments = tool.input_schema().clone();
        if let Some(fields) = arguments.as_object_mut() {
            fields.insert("description".into(), Value::from(tool.description()));
        }
        bindings.insert(tool.name().to_owned(), arguments);
    }
    let mut schema = coordinator.input_schema().clone();
    if schema.is_boolean() {
        schema = serde_json::json!({"allOf":[schema]});
    }
    schema["$defs"] = Value::Object(bindings);
    let description = format!(
        "{} Use each $defs entry as the argument schema for await tools.<name>(args). These bindings are available only in this program.",
        coordinator.description()
    );
    Ok(ToolDefinition::new("run_code", description, schema)?
        .with_program_role(ToolProgramRole::Coordinator))
}
