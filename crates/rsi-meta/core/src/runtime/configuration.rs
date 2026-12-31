#![allow(clippy::wildcard_imports)] // This is one implementation partition of runtime.

use super::*;
use rsi_meta_contract::{JsonValueError, fixed_json_encoding, inspect_json};
use serde_json::Value;

impl Runtime {
    pub(super) fn validate_config(config: &ConfigValue, limits: &PayloadLimits) -> Result<usize> {
        let maximum = limits.maximum_config_bytes;
        let too_large = || {
            MetaError::InvalidConfig(format!(
                "JSON encoding exceeds the configured {maximum}-byte limit"
            ))
        };
        // A validated Runtime admits at least one node at depth one.
        if let Some(bytes) = fixed_json_encoding(config) {
            rsi_counters::observe!(Budgets);
            return (bytes.len() <= maximum)
                .then_some(bytes.len())
                .ok_or_else(too_large);
        }
        rsi_counters::observe!(Verification);
        rsi_counters::observe!(Budgets);
        let depth = limits.maximum_json_depth;
        let nodes = limits.maximum_json_nodes;
        let (_, bytes) = inspect_json(config, depth - 1, nodes, Some(maximum), |_| {
            Ok::<_, std::convert::Infallible>(())
        })
        .map_err(|error| {
            MetaError::InvalidConfig(match error {
                JsonValueError::TooDeep => {
                    format!("JSON nesting exceeds the configured depth limit of {depth}")
                }
                JsonValueError::TooManyNodes => {
                    format!("JSON value exceeds the configured node limit of {nodes}")
                }
            })
        })?;
        rsi_counters::observe!(Budgets);
        (bytes <= maximum).then_some(bytes).ok_or_else(too_large)
    }
}

pub(super) struct OwnedJsonValue {
    value: Option<Arc<Value>>,
}

impl OwnedJsonValue {
    pub(super) fn new(value: impl Into<Arc<Value>>) -> Self {
        Self {
            value: Some(value.into()),
        }
    }

    pub(super) fn as_value(&self) -> &Value {
        self.value
            .as_ref()
            .expect("owned JSON value remains available until consumed")
    }

    pub(super) fn into_inner(mut self) -> Arc<Value> {
        self.value
            .take()
            .expect("owned JSON value can only be consumed once")
    }
}

impl Drop for OwnedJsonValue {
    fn drop(&mut self) {
        if let Some(value) = self.value.take().and_then(Arc::into_inner) {
            drop_json_value_iteratively(value);
        }
    }
}

fn drop_json_value_iteratively(value: Value) {
    enum Children {
        Array(std::vec::IntoIter<Value>),
        Object(serde_json::map::IntoIter),
    }

    impl Children {
        fn next(&mut self) -> Option<Value> {
            match self {
                Self::Array(values) => values.next(),
                Self::Object(values) => values.next().map(|(_, value)| value),
            }
        }
    }

    let mut current = Some(value);
    let mut parents = Vec::<Children>::new();
    loop {
        if let Some(value) = current.take() {
            match value {
                Value::Array(values) => parents.push(Children::Array(values.into_iter())),
                Value::Object(values) => parents.push(Children::Object(values.into_iter())),
                Value::Null | Value::Bool(_) | Value::Number(_) | Value::String(_) => {}
            }
        }

        let Some(children) = parents.last_mut() else {
            break;
        };
        if let Some(value) = children.next() {
            current = Some(value);
        } else {
            parents.pop();
        }
    }
}
