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
    struct Counter(usize);

    impl std::io::Write for Counter {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            self.0 = self
                .0
                .checked_add(bytes.len())
                .ok_or_else(|| std::io::Error::other("encoded JSON length overflowed"))?;
            Ok(bytes.len())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    let mut counter = Counter(0);
    serde_json::to_writer(&mut counter, value).map_err(|error| error.to_string())?;
    Ok(counter.0)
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
    validate_json_at::<false>(value, 0, &mut 0, &mut 0, |_, _| 0)
}

// A non-ASCII UTF-8 byte passes through unchanged. Only ASCII can expand.
const JSON_WIDTHS: [u8; 256] = {
    let mut widths = [1; 256];
    let mut byte = 0u8;
    while byte < 128 {
        widths[byte as usize] = match byte {
            b'"' | b'\\' | b'\x08' | b'\x0c' | b'\n' | b'\r' | b'\t' => 2,
            0..=0x1f => 6,
            _ => 1,
        };
        byte += 1;
    }
    widths
};

/// UTF-8 bytes of one character inside a compact JSON string.
#[must_use]
pub const fn json_escaped_char_len(ch: char) -> usize {
    if ch.is_ascii() {
        JSON_WIDTHS[ch as usize] as usize
    } else {
        ch.len_utf8()
    }
}

/// Compact JSON bytes including both quotes, saturating on overflow.
#[must_use]
pub fn json_escaped_str_len(text: &str) -> usize {
    text.bytes().fold(2, |len, byte| {
        len.saturating_add(usize::from(JSON_WIDTHS[usize::from(byte)]))
    })
}

/// Validates the parsed JSON and measures its compact encoding, saturating on overflow.
///
/// # Errors
/// Returns the same depth or node-count error as [`validate_json_structure`].
pub fn validated_compact_json_len(value: &Value) -> Result<usize, JsonStructureError> {
    let mut bytes = 0;
    validate_json_at::<true>(value, 0, &mut 0, &mut bytes, |_, text| {
        json_escaped_str_len(text)
    })?;
    Ok(bytes)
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
    let mut bytes = 0;
    validate_json_at::<true>(value, 0, &mut 0, &mut bytes, |used, text| {
        if text.len() > maximum.saturating_sub(used) {
            usize::MAX
        } else {
            json_escaped_str_len(text)
        }
    })?;
    Ok(bytes <= maximum)
}

fn validate_json_at<const MEASURE: bool>(
    value: &Value,
    depth: usize,
    nodes: &mut usize,
    bytes: &mut usize,
    string_len: impl Fn(usize, &str) -> usize + Copy,
) -> Result<(), JsonStructureError> {
    if depth > MAX_JSON_DEPTH {
        return Err(JsonStructureError::TooDeep);
    }
    *nodes += 1;
    if *nodes > MAX_JSON_NODES {
        return Err(JsonStructureError::TooManyNodes);
    }
    // Containers contribute both delimiters and one comma between adjacent entries.
    if MEASURE {
        *bytes = bytes.saturating_add(match value {
            Value::Null | Value::Bool(true) => 4,
            Value::Bool(false) => 5,
            Value::Number(n) => n.as_str().len(),
            Value::String(text) => string_len(*bytes, text),
            Value::Array(items) => 2 + items.len().saturating_sub(1),
            Value::Object(items) => 2 + items.len().saturating_sub(1),
        });
    }
    match value {
        Value::Array(values) => {
            for value in values {
                validate_json_at::<MEASURE>(value, depth + 1, nodes, bytes, string_len)?;
            }
        }
        Value::Object(values) => {
            for (key, value) in values {
                if MEASURE {
                    *bytes = bytes
                        .saturating_add(string_len(*bytes, key))
                        .saturating_add(1);
                }
                validate_json_at::<MEASURE>(value, depth + 1, nodes, bytes, string_len)?;
            }
        }
        Value::Null | Value::Bool(_) | Value::String(_) | Value::Number(_) => {}
    }
    Ok(())
}
