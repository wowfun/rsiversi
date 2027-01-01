use super::{
    Result, SessionError, StepToolName, step_tool_index, validate_identifier, validate_safe_text,
};
use rsi_tools_protocol::MAXIMUM_REGISTERED_TOOLS;
use serde::{Deserialize, Serialize};
use std::{collections::BTreeSet, sync::Arc};

/// One application declaration actually selected for a Conversation request.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(any(test, feature = "schema"), derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct ApplicationToolBinding {
    /// Model-visible name selected from the captured runtime.
    pub name: String,
    /// Registration occurrence in the application process.
    pub registration: String,
    /// Registration owner authenticated by the native retained-result identity.
    pub owner: String,
}

impl ApplicationToolBinding {
    /// Looks up an exact name in the sorted registrations of a captured or replayed Step.
    pub fn find<'a>(bindings: &'a [Self], name: &str) -> Option<&'a Self> {
        let index = bindings
            .binary_search_by(|binding| binding.name.as_str().cmp(name))
            .ok()?;
        Some(&bindings[index])
    }
}

/// Application participation in one model request series.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(any(test, feature = "schema"), derive(schemars::JsonSchema))]
#[serde(tag = "state", rename_all = "snake_case", deny_unknown_fields)]
pub enum ApplicationToolView {
    /// The selected process did not supply an executable catalog by preparation.
    Unavailable {
        /// Bounded operator diagnostic.
        reason: String,
    },
    /// Names and identities of the exact selected registration occurrences.
    Ready {
        /// Application process incarnation.
        generation: String,
        /// Ordered by exact tool name.
        #[cfg_attr(
            any(test, feature = "schema"),
            schemars(with = "Vec<ApplicationToolBinding>")
        )]
        tools: Arc<[ApplicationToolBinding]>,
    },
}

impl ApplicationToolView {
    /// Keeps the registrations of a sorted Step selection. A complete match shares the capture.
    #[must_use]
    pub fn selected(&self, names: &[StepToolName]) -> Self {
        let Self::Ready { generation, tools } = self else {
            return self.clone();
        };
        let admitted = |tool: &ApplicationToolBinding| step_tool_index(names, &tool.name).is_some();
        let Some(first_hidden) = tools.iter().position(|tool| !admitted(tool)) else {
            return self.clone();
        };
        let tools = tools[..first_hidden]
            .iter()
            .chain(
                tools[first_hidden + 1..]
                    .iter()
                    .filter(|tool| admitted(tool)),
            )
            .cloned()
            .collect();
        Self::Ready {
            generation: generation.clone(),
            tools,
        }
    }

    /// Checks the unfiltered registration view when the request source is captured.
    pub fn validate(&self) -> Result<()> {
        self.check_bindings(|name| rsi_tools_protocol::validate_model_tool_name(name).is_ok())
    }

    /// Only the validated names of the producing Step may appear in its Fact.
    pub(super) fn validate_selected(&self, selected: &[StepToolName]) -> Result<()> {
        self.check_bindings(|name| step_tool_index(selected, name).is_some())
    }

    fn check_bindings(&self, admitted: impl Fn(&str) -> bool) -> Result<()> {
        match self {
            Self::Unavailable { reason } => {
                validate_safe_text("application tool diagnostic", reason, 512, false)
            }
            Self::Ready { generation, tools } => {
                validate_identifier("application generation", generation)?;
                if tools.len() > MAXIMUM_REGISTERED_TOOLS {
                    return Err(SessionError::Invalid(
                        "application tool count exceeds capacity".into(),
                    ));
                }
                let mut owners = BTreeSet::new();
                let mut registrations = BTreeSet::new();
                let mut previous = None;
                for row in tools.iter() {
                    let name = row.name.as_str();
                    if previous.is_some_and(|last| last >= name)
                        || !admitted(name)
                        || !owners.insert(&row.owner)
                        || !registrations.insert(&row.registration)
                    {
                        return Err(SessionError::Invalid(
                            "ambiguous or unselected application tool registration".into(),
                        ));
                    }
                    validate_identifier("application registration", &row.registration)?;
                    rsi_tools_protocol::validate_identifier("application tool owner", &row.owner)
                        .map_err(|e| SessionError::Invalid(e.to_string()))?;
                    previous = Some(name);
                }
                Ok(())
            }
        }
    }
    /// Selected registrations, empty while the application is unavailable.
    #[must_use]
    pub fn bindings(&self) -> &[ApplicationToolBinding] {
        match self {
            Self::Ready { tools, .. } => tools,
            Self::Unavailable { .. } => &[],
        }
    }
}
