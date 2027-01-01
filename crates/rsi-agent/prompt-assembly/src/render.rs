//! Single-pass variable interpolation and presentation ordering.

use crate::{PresentedText, invalid};
use rsi_agent_composition_protocol::ContributionResult;
use std::collections::BTreeMap;

/// Position for admitted names not explicitly listed in the presentation order.
pub const TOOL_ORDER_REST: &str = "<unlisted-tools>";

pub(crate) fn variable_name(name: &str) -> bool {
    let mut bytes = name.bytes();
    bytes.next().is_some_and(|byte| byte.is_ascii_lowercase())
        && bytes.all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'_')
}

pub(crate) fn names(a: &str, b: &str) -> std::cmp::Ordering {
    a.encode_utf16().cmp(b.encode_utf16())
}

pub(crate) fn interpolate(
    section: &mut PresentedText,
    variables: &BTreeMap<String, Option<String>>,
) -> ContributionResult<String> {
    if !section.interpolate || !section.text.contains("{{") {
        return Ok(std::mem::take(&mut section.text));
    }
    let mut result = String::with_capacity(section.text.len());
    let mut rest = section.text.as_str();
    while let Some(open) = rest.find("{{") {
        result.push_str(&rest[..open]);
        let after = &rest[open + 2..];
        let Some(close) = after.find("}}") else {
            result.push_str(&rest[open..]);
            return Ok(result);
        };
        let name = &after[..close];
        if !variable_name(name) {
            return Err(invalid(format!(
                "malformed prompt variable in {}",
                section.name
            )));
        }
        let value = variables.get(name).ok_or_else(|| {
            invalid(format!(
                "unknown prompt variable {name} in {}",
                section.name
            ))
        })?;
        let value = value.as_ref().ok_or_else(|| {
            invalid(format!(
                "unresolved prompt variable {name} in {}",
                section.name
            ))
        })?;
        result.push_str(value);
        rest = &after[close + 2..];
    }
    result.push_str(rest);
    Ok(result)
}

pub(crate) fn positions(order: Option<Vec<String>>) -> ContributionResult<BTreeMap<String, usize>> {
    let mut positions = BTreeMap::new();
    let Some(order) = order else {
        return Ok(positions);
    };
    for (rank, name) in order.into_iter().enumerate() {
        match positions.entry(name) {
            std::collections::btree_map::Entry::Occupied(entry) => {
                return Err(invalid(format!(
                    "duplicate Tool presentation name {}",
                    entry.key()
                )));
            }
            std::collections::btree_map::Entry::Vacant(entry) => {
                entry.insert(rank);
            }
        }
    }
    if !positions.contains_key(TOOL_ORDER_REST) {
        return Err(invalid("Tool presentation requires <unlisted-tools>"));
    }
    Ok(positions)
}

pub(crate) fn ordered_tools(
    admitted: &[rsi_agent_session_protocol::StepToolName],
    known: &dyn Fn(&str) -> bool,
    positions: &BTreeMap<String, usize>,
) -> ContributionResult<Option<Vec<usize>>> {
    if admitted.iter().any(|name| name == TOOL_ORDER_REST) {
        return Err(invalid(
            "reserved Tool presentation marker used as a Tool name",
        ));
    }
    let Some(&rest) = positions.get(TOOL_ORDER_REST) else {
        return Ok(None);
    };
    if let Some(name) = positions
        .keys()
        .find(|&name| name != TOOL_ORDER_REST && !known(name))
    {
        return Err(invalid(format!(
            "unregistered Tool presentation name {name}"
        )));
    }
    let mut result: Vec<_> = (0..admitted.len()).collect();
    let rank = |name: &str| positions.get(name).copied().unwrap_or(rest);
    result.sort_unstable_by(|&i, &j| {
        let (a, b) = (&admitted[i], &admitted[j]);
        rank(a).cmp(&rank(b)).then_with(|| names(a, b))
    });
    Ok(Some(result))
}
