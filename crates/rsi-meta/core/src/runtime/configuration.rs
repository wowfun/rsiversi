#![allow(clippy::wildcard_imports)] // This is one implementation partition of runtime.

use super::*;
use rsi_meta_contract::{fixed_json_encoding, write_bounded_compact_json};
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
        validate_json_shape(config, limits.maximum_json_depth, limits.maximum_json_nodes)
            .map_err(MetaError::InvalidConfig)?;
        rsi_counters::observe!(Serialization);
        rsi_counters::observe!(Counting);
        rsi_counters::observe!(Budgets);
        write_bounded_compact_json(std::io::sink(), config, maximum).map_err(|_| too_large())
    }
}

pub(super) struct OwnedJsonValue {
    value: Option<Value>,
}

impl OwnedJsonValue {
    pub(super) fn new(value: Value) -> Self {
        Self { value: Some(value) }
    }

    pub(super) fn as_value(&self) -> &Value {
        self.value
            .as_ref()
            .expect("owned JSON value remains available until consumed")
    }

    pub(super) fn into_inner(mut self) -> Value {
        self.value
            .take()
            .expect("owned JSON value can only be consumed once")
    }
}

impl Drop for OwnedJsonValue {
    fn drop(&mut self) {
        if let Some(value) = self.value.take() {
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

fn validate_json_shape(
    value: &Value,
    maximum_depth: usize,
    maximum_nodes: usize,
) -> std::result::Result<(), String> {
    enum Pending<'value> {
        Value(&'value Value, usize),
        Array(std::slice::Iter<'value, Value>, usize),
        Object(serde_json::map::Values<'value>, usize),
    }

    let mut pending = vec![Pending::Value(value, 1_usize)];
    let mut nodes = 0_usize;
    while let Some(next) = pending.pop() {
        match next {
            Pending::Value(value, depth) => {
                if depth > maximum_depth {
                    return Err(format!(
                        "JSON nesting exceeds the configured depth limit of {maximum_depth}"
                    ));
                }
                nodes = nodes
                    .checked_add(1)
                    .ok_or_else(|| "JSON node count overflowed".to_owned())?;
                if nodes > maximum_nodes {
                    return Err(format!(
                        "JSON value exceeds the configured node limit of {maximum_nodes}"
                    ));
                }
                match value {
                    Value::Array(values) if !values.is_empty() => {
                        let child_depth = depth
                            .checked_add(1)
                            .ok_or_else(|| "JSON nesting depth overflowed".to_owned())?;
                        pending.push(Pending::Array(values.iter(), child_depth));
                    }
                    Value::Object(values) if !values.is_empty() => {
                        let child_depth = depth
                            .checked_add(1)
                            .ok_or_else(|| "JSON nesting depth overflowed".to_owned())?;
                        pending.push(Pending::Object(values.values(), child_depth));
                    }
                    Value::Null
                    | Value::Bool(_)
                    | Value::Number(_)
                    | Value::String(_)
                    | Value::Array(_)
                    | Value::Object(_) => {}
                }
            }
            Pending::Array(mut values, depth) => {
                if let Some(value) = values.next() {
                    pending.push(Pending::Array(values, depth));
                    pending.push(Pending::Value(value, depth));
                }
            }
            Pending::Object(mut values, depth) => {
                if let Some(value) = values.next() {
                    pending.push(Pending::Object(values, depth));
                    pending.push(Pending::Value(value, depth));
                }
            }
        }
    }
    Ok(())
}
