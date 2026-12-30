//! Source-attributed advice over already settled model calls.

#![deny(unsafe_code)]
#![warn(missing_docs)]

use async_trait::async_trait;
use rsi_agent_composition_protocol::{
    ContributionInput, ContributionKind, ContributionRegistrarContract, ContributionRegistration,
    ToolAdvice, ToolAdvisor,
};
use rsi_agent_session_protocol::{ContributionId, SessionFact, SessionFactBody};
use rsi_meta::{ActivationPlan, ConfigValue, MetaError, PluginFactory, PreparedActivation};
use serde::Deserialize;
use std::sync::Arc;

#[cfg(test)]
mod tests;

const CONTRIBUTION: &str = "rsi.repeat-tool-reminder";
const MAXIMUM_COUNT: u32 = 1_000_001;

#[derive(Debug, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct Config {
    thresholds: Vec<u32>,
    include: Option<Vec<String>>,
    exclude: Vec<String>,
}
impl Default for Config {
    fn default() -> Self {
        Self {
            thresholds: vec![3, 5, 8],
            include: None,
            exclude: Vec::new(),
        }
    }
}
impl Config {
    fn parse(value: &ConfigValue) -> rsi_meta::Result<Self> {
        let mut config: Self = if value.is_null() {
            Self::default()
        } else {
            Self::deserialize(value).map_err(|error| MetaError::InvalidInput(error.to_string()))?
        };
        config.thresholds.sort_unstable();
        if config.thresholds.is_empty()
            || config.thresholds.len() > 32
            || config
                .thresholds
                .iter()
                .any(|count| !(2..MAXIMUM_COUNT).contains(count))
            || config.thresholds.windows(2).any(|pair| pair[0] == pair[1])
        {
            return Err(MetaError::InvalidInput(
                "repeat thresholds require 1..=32 unique counts in 2..=1000000".into(),
            ));
        }
        for names in config
            .include
            .iter_mut()
            .chain(std::iter::once(&mut config.exclude))
        {
            if names.len() > 64 {
                return Err(MetaError::InvalidInput(
                    "repeat Tool filter exceeds 64 names".into(),
                ));
            }
            names.sort_unstable();
            if names.windows(2).any(|pair| pair[0] == pair[1]) {
                return Err(MetaError::InvalidInput(
                    "repeat Tool filter has duplicate names".into(),
                ));
            }
            for name in names {
                rsi_tools_protocol::validate_model_tool_name(name)
                    .map_err(|e| MetaError::InvalidInput(e.to_string()))?;
            }
        }
        Ok(config)
    }
    fn tracks(&self, name: &str) -> bool {
        let contains = |names: &Vec<String>| {
            names
                .binary_search_by(|entry| entry.as_str().cmp(name))
                .is_ok()
        };
        !contains(&self.exclude) && self.include.as_ref().is_none_or(contains)
    }

    fn retained_bytes(&self) -> usize {
        std::mem::size_of::<Self>()
            + self.thresholds.capacity() * std::mem::size_of::<u32>()
            + self
                .include
                .iter()
                .chain([&self.exclude])
                .map(|names| {
                    names.capacity() * std::mem::size_of::<String>()
                        + names.iter().map(String::capacity).sum::<usize>()
                })
                .sum::<usize>()
    }
}

fn request(fact: &SessionFact) -> (&str, &ConfigValue) {
    match fact.body() {
        SessionFactBody::ToolIntent {
            name, arguments, ..
        }
        | SessionFactBody::ToolRejected {
            name, arguments, ..
        } => (name, arguments),
        _ => unreachable!("the Executor supplies a published request"),
    }
}

impl ToolAdvisor for Config {
    fn start(self: Arc<Self>) -> ToolAdvice {
        let mut last: Option<Arc<SessionFact>> = None;
        let mut count = 0_u32;
        Box::new(move |call| {
            let current = call.request();
            let (name, args) = request(current);
            if !self.tracks(name) {
                return None;
            }
            if last
                .as_deref()
                .is_some_and(|prior| request(prior) == (name, args))
            {
                count = count.saturating_add(1);
            } else {
                last = Some(Arc::clone(current));
                count = 1;
            }
            self.thresholds.binary_search(&count).is_ok().then(|| {
                ContributionInput::context(format!("Tool {name} has been called {count} consecutive times with identical arguments. Analyze the previous result before repeating it. Use a different approach or finish when the task is complete."))
            })
        })
    }
}

/// Agent-only, Turn-local repeat reminder.
#[derive(Clone, Copy, Debug, Default)]
pub struct RepeatToolReminderFactory;
#[async_trait]
impl PluginFactory for RepeatToolReminderFactory {
    fn prepare(&self, desired: &ConfigValue) -> rsi_meta::Result<PreparedActivation> {
        let config = Config::parse(desired)?;
        let bytes = config.retained_bytes();
        Ok(PreparedActivation::unchanged_with_state(config, bytes)
            .requiring_local::<ContributionRegistrarContract>())
    }
    async fn activate(&self, mut plan: ActivationPlan) -> rsi_meta::Result<()> {
        let config: Config = plan.take_state()?;
        let lease = plan
            .local::<ContributionRegistrarContract>()?
            .register(
                &plan.context().registration_context()?,
                ContributionRegistration::new(
                    ContributionId::new(CONTRIBUTION).expect("static contribution"),
                    30,
                    ContributionKind::ToolAdvice(Arc::new(config)),
                ),
            )
            .map_err(|error| MetaError::Activation(error.to_string()))?;
        plan.defer(
            "withdraw repeat reminder",
            Box::new(move || {
                Box::pin(async move {
                    drop(lease);
                    Ok(())
                })
            }),
        )
    }
}
