pub use rsi_meta_contract::{json_escaped_char_len, json_escaped_str_len};
use serde_json::Value;
use std::fmt;

use crate::{MAX_ID_BYTES, MAX_JSON_DEPTH, MAX_JSON_NODES};

/// Validates the shared provider-neutral identifier syntax and byte bound.
pub fn identifier(field: &str, value: &str) -> Result<(), String> {
    if value.is_empty()
        || value.len() > MAX_ID_BYTES
        || !value.bytes().all(|byte| matches!(byte, 0x21..=0x7e))
    {
        return Err(format!(
            "{field} must contain 1..={MAX_ID_BYTES} non-whitespace printable ASCII bytes"
        ));
    }
    Ok(())
}

/// Validates an optional operator-configured UI display name for a language model.
pub fn model_display_name(field: &str, value: &str) -> Result<(), String> {
    if value.trim().is_empty()
        || value.len() > crate::MAX_MODEL_DISPLAY_NAME_BYTES
        || value.chars().any(char::is_control)
    {
        return Err(format!(
            "{field} must contain 1..={} non-blank UTF-8 bytes without control characters",
            crate::MAX_MODEL_DISPLAY_NAME_BYTES
        ));
    }
    Ok(())
}

pub(crate) fn tool_name(field: &str, value: &str) -> Result<(), String> {
    if value.is_empty()
        || value.len() > MAX_ID_BYTES
        || !value.bytes().enumerate().all(|(index, byte)| {
            byte.is_ascii_alphanumeric() || (index > 0 && matches!(byte, b'.' | b'_' | b'-'))
        })
    {
        return Err(format!(
            "{field} must start with an ASCII alphanumeric and contain only ASCII alphanumerics, '.', '_', or '-'"
        ));
    }
    Ok(())
}

pub(crate) fn encoded_len(value: &(impl serde::Serialize + ?Sized)) -> Result<usize, String> {
    rsi_meta_contract::write_bounded_compact_json(std::io::sink(), value, usize::MAX)
        .map_err(|error| error.to_string())
}

pub(crate) fn safe_text(
    field: &str,
    value: &str,
    maximum_bytes: usize,
    allow_empty: bool,
) -> Result<(), String> {
    if (!allow_empty && value.is_empty())
        || value.len() > maximum_bytes
        || value.as_bytes().contains(&0)
    {
        return Err(format!(
            "{field} must contain {}..={maximum_bytes} safe UTF-8 bytes",
            usize::from(!allow_empty)
        ));
    }
    Ok(())
}

/// Why an arbitrary JSON value exceeds the provider-neutral structure bound.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum JsonStructureError {
    TooDeep,
    TooManyNodes,
}

impl fmt::Display for JsonStructureError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::TooDeep => write!(formatter, "JSON nesting exceeds {MAX_JSON_DEPTH}"),
            Self::TooManyNodes => {
                write!(formatter, "JSON node count exceeds {MAX_JSON_NODES}")
            }
        }
    }
}

impl std::error::Error for JsonStructureError {}

/// Enforces the shared nesting-depth and node-count limits on arbitrary JSON.
pub fn validate_json_structure(value: &Value) -> Result<(), JsonStructureError> {
    inspect(value, None).map(drop)
}

/// Validates the parsed JSON and measures its compact encoding, saturating on overflow.
///
/// # Errors
/// Returns the same depth or node-count error as [`validate_json_structure`].
pub fn validated_compact_json_len(value: &Value) -> Result<usize, JsonStructureError> {
    inspect(value, Some(usize::MAX))
}

/// Checks whether compact JSON fits while validating nesting and node count.
///
/// # Errors
/// Reports the same nesting and node errors as [`validate_json_structure`],
/// including when an earlier part already exceeds the byte limit.
pub fn validated_compact_json_fits(
    value: &Value,
    maximum: usize,
) -> Result<bool, JsonStructureError> {
    Ok(inspect(value, Some(maximum))? <= maximum)
}

fn inspect(value: &Value, maximum: Option<usize>) -> Result<usize, JsonStructureError> {
    use rsi_meta_contract::JsonValueError;
    rsi_meta_contract::inspect_json(value, MAX_JSON_DEPTH, MAX_JSON_NODES, maximum, |_| {
        Ok::<_, std::convert::Infallible>(())
    })
    .map(|(_, bytes)| bytes)
    .map_err(|error| match error {
        JsonValueError::TooDeep => JsonStructureError::TooDeep,
        JsonValueError::TooManyNodes => JsonStructureError::TooManyNodes,
    })
}
