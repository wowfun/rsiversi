//! Validated output metadata, independent of model and presentation protocols.

use crate::{Result, ToolContent, ToolError, ToolResult, validate_identifier, validate_json};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeSet,
    fmt,
    io::Write,
    marker::PhantomData,
    sync::{Arc, OnceLock},
};

/// Maximum encoded bytes of one complete output declaration.
pub const MAXIMUM_TOOL_OUTPUT_DECLARATION_BYTES: usize = 64 * 1024;
/// Maximum declaration bytes, including names, in one immutable Tool catalog.
pub const MAXIMUM_TOOL_OUTPUT_CATALOG_BYTES: usize = 2 * 1024 * 1024;

/// Immutable successful-output contract. Construction and decoding validate it.
#[derive(schemars::JsonSchema, Clone)]
#[schemars(with = "WireDeclaration")]
pub struct ToolOutputDeclaration(Arc<Declaration>);

struct Declaration {
    wire: WireDeclaration,
    validator: OnceLock<jsonschema::Validator>,
    compares_objects: bool,
    encoded_len: usize,
}

#[derive(schemars::JsonSchema, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct WireDeclaration {
    contract_id: String,
    version: u32,
    schema: Value,
    schema_digest: String,
}

impl ToolOutputDeclaration {
    /// Builds a declaration using the bounded schema dialect in the package contract.
    pub fn new(contract_id: impl Into<String>, version: u32, schema: Value) -> Result<Self> {
        const DIGEST_HEX_BYTES: usize = 64;
        let contract_id = contract_id.into();
        validate_identifier("tool output contract", &contract_id)?;
        if version == 0 {
            return Err(invalid("tool output contract version must be positive"));
        }
        crate::validate_json_node("tool output schema", &schema, 32 + 1, &mut 1024)?;
        let mut wire = WireDeclaration {
            contract_id,
            version,
            schema_digest: String::new(),
            schema,
        };
        // Sorting keys preserves byte length. Account for the hex digest before hashing.
        let encoded_len = bounded_json_len(
            &wire,
            MAXIMUM_TOOL_OUTPUT_DECLARATION_BYTES - DIGEST_HEX_BYTES,
            "tool output declaration",
        )? + DIGEST_HEX_BYTES;
        let mut compares_objects = false;
        validate_schema(&wire.schema, &mut compares_objects)?;
        wire.schema.sort_all_objects();
        let mut hash = Sha256::new();
        serde_json::to_writer(&mut hash, &wire.schema)
            .map_err(|_| invalid("tool output schema encoding failed"))?;
        wire.schema_digest = format!("{:x}", hash.finalize());
        Ok(Self(Arc::new(Declaration {
            wire,
            validator: OnceLock::new(),
            compares_objects,
            encoded_len,
        })))
    }

    /// Stable author-declared contract identity.
    pub fn contract_id(&self) -> &str {
        &self.0.wire.contract_id
    }
    /// Positive author-declared contract version.
    pub fn version(&self) -> u32 {
        self.0.wire.version
    }
    /// Canonical schema with recursively ordered object keys.
    pub fn schema(&self) -> &Value {
        &self.0.wire.schema
    }
    /// Lowercase SHA-256 of the canonical compact schema.
    pub fn schema_digest(&self) -> &str {
        &self.0.wire.schema_digest
    }
    /// Complete compact declaration size, computed at its validation boundary.
    pub fn encoded_len(&self) -> usize {
        self.0.encoded_len
    }

    /// Checks a canonical value imported across an author or foreign boundary.
    /// Errors never include result values or schema annotations.
    ///
    /// # Panics
    /// Panics if the Draft 7 compiler rejects our admitted schema subset.
    pub fn validate_value(&self, value: &Value) -> Result<()> {
        validate_json("tool output value", value)?;
        let validator = self.0.validator.get_or_init(|| {
            jsonschema::options()
                .with_draft(jsonschema::Draft::Draft7)
                .build(&self.0.wire.schema)
                .expect("admitted tool output schema builds Draft 7 validator")
        });
        // The pinned validator compares objects in const and enum by iteration order.
        let mut sorted;
        let instance = if self.0.compares_objects {
            sorted = value.clone();
            sorted.sort_all_objects();
            &sorted
        } else {
            value
        };
        if !validator.is_valid(instance) {
            return Err(invalid(
                "tool output value does not match its declared schema",
            ));
        }
        Ok(())
    }
}

impl fmt::Debug for ToolOutputDeclaration {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.wire.fmt(formatter)
    }
}
impl PartialEq for ToolOutputDeclaration {
    fn eq(&self, other: &Self) -> bool {
        self.0.wire == other.0.wire
    }
}
impl Serialize for ToolOutputDeclaration {
    fn serialize<S: serde::Serializer>(
        &self,
        serializer: S,
    ) -> std::result::Result<S::Ok, S::Error> {
        self.0.wire.serialize(serializer)
    }
}
impl<'de> Deserialize<'de> for ToolOutputDeclaration {
    fn deserialize<D: serde::Deserializer<'de>>(
        deserializer: D,
    ) -> std::result::Result<Self, D::Error> {
        let wire = WireDeclaration::deserialize(deserializer)?;
        let result = Self::new(wire.contract_id, wire.version, wire.schema)
            .map_err(serde::de::Error::custom)?;
        if result.schema_digest() != wire.schema_digest {
            return Err(serde::de::Error::custom(
                "tool output schema digest mismatch",
            ));
        }
        Ok(result)
    }
}

/// Author helper producing canonical JSON and model content from one Rust value.
/// The renderer must be pure; UI rendering remains a consumer of the declaration.
pub struct TypedToolOutput<T> {
    declaration: ToolOutputDeclaration,
    render: fn(&T) -> Vec<ToolContent>,
    marker: PhantomData<fn(T)>,
}
impl<T: Serialize> TypedToolOutput<T> {
    /// Binds a declaration and pure model renderer to the author's result type.
    pub fn new(declaration: ToolOutputDeclaration, render: fn(&T) -> Vec<ToolContent>) -> Self {
        Self {
            declaration,
            render,
            marker: PhantomData,
        }
    }
    /// Declaration to register with the Tool implementation.
    pub fn declaration(&self) -> &ToolOutputDeclaration {
        &self.declaration
    }
    /// Serializes and validates one successful result before rendering it.
    pub fn result(&self, value: &T) -> Result<ToolResult> {
        let canonical =
            serde_json::to_value(value).map_err(|_| invalid("tool output serialization failed"))?;
        self.declaration.validate_value(&canonical)?;
        ToolResult::from_validated_value(canonical, (self.render)(value), false)
    }
}
impl<T> fmt::Debug for TypedToolOutput<T> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("TypedToolOutput")
            .field("declaration", &self.declaration)
            .finish_non_exhaustive()
    }
}

fn invalid(message: &str) -> ToolError {
    ToolError::InvalidInput(message.into())
}

fn contains_object(value: &Value) -> bool {
    value.is_object()
        || value
            .as_array()
            .is_some_and(|items| items.iter().any(contains_object))
}

fn is_draft7_type_name(name: &str) -> bool {
    matches!(
        name,
        "null" | "boolean" | "object" | "array" | "number" | "integer" | "string"
    )
}

fn validate_schema(schema: &Value, compares_objects: &mut bool) -> Result<()> {
    if schema.is_boolean() {
        return Ok(());
    }
    let map = schema
        .as_object()
        .ok_or_else(|| invalid("tool output schema must be an object or boolean"))?;
    for (key, value) in map {
        match key.as_str() {
            "type" => match value {
                Value::String(name) if is_draft7_type_name(name) => {}
                Value::Array(items) if !items.is_empty() => {
                    let mut seen = BTreeSet::new();
                    for item in items {
                        let name = item
                            .as_str()
                            .filter(|name| is_draft7_type_name(name))
                            .ok_or_else(|| invalid("invalid tool output schema type"))?;
                        if !seen.insert(name) {
                            return Err(invalid("duplicate tool output schema type"));
                        }
                    }
                }
                _ => return Err(invalid("invalid tool output schema type")),
            },
            "required" => {
                let items = value
                    .as_array()
                    .ok_or_else(|| invalid("invalid tool output required list"))?;
                let mut seen = BTreeSet::new();
                for item in items {
                    let name = item
                        .as_str()
                        .ok_or_else(|| invalid("invalid tool output required entry"))?;
                    if !seen.insert(name) {
                        return Err(invalid("duplicate tool output required entry"));
                    }
                }
            }
            "enum" => {
                let items = value
                    .as_array()
                    .filter(|arr| !arr.is_empty())
                    .ok_or_else(|| invalid("invalid tool output schema enum"))?;
                *compares_objects |= items.iter().any(contains_object);
            }
            "title" | "description" => {
                if !value.is_string() {
                    return Err(invalid("invalid tool output schema annotation"));
                }
            }
            "examples" => {
                if !value.is_array() {
                    return Err(invalid("invalid tool output schema examples"));
                }
            }
            "const" => *compares_objects |= contains_object(value),
            "default" => {}
            "properties" => {
                let properties = value
                    .as_object()
                    .ok_or_else(|| invalid("invalid tool output properties"))?;
                for schema in properties.values() {
                    validate_schema(schema, compares_objects)?;
                }
            }
            "items" | "additionalProperties" => validate_schema(value, compares_objects)?,
            "oneOf" | "anyOf" => {
                let variants = value
                    .as_array()
                    .filter(|arr| !arr.is_empty())
                    .ok_or_else(|| invalid("invalid tool output schema union"))?;
                for variant in variants {
                    validate_schema(variant, compares_objects)?;
                }
            }
            _ => return Err(invalid("unsupported tool output schema keyword")),
        }
    }
    Ok(())
}

pub(super) fn bounded_json_len(
    value: &impl Serialize,
    maximum: usize,
    kind: &str,
) -> Result<usize> {
    write_bounded_json(std::io::sink(), value, maximum, kind)
}

pub(super) fn write_bounded_json(
    writer: impl Write,
    value: &impl Serialize,
    maximum: usize,
    kind: &str,
) -> Result<usize> {
    struct Bounded<W> {
        writer: W,
        remaining: usize,
    }

    impl<W: Write> Write for Bounded<W> {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            self.remaining = self
                .remaining
                .checked_sub(bytes.len())
                .ok_or_else(|| std::io::Error::other("encoded value exceeds byte limit"))?;
            self.writer.write_all(bytes)?;
            Ok(bytes.len())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            self.writer.flush()
        }
    }

    let mut bounded = Bounded {
        writer,
        remaining: maximum,
    };
    serde_json::to_writer(&mut bounded, value)
        .map_err(|_| invalid(&format!("{kind} exceeds its byte bound")))?;
    Ok(maximum - bounded.remaining)
}
