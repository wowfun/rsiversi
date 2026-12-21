//! Small explicit wire declarations, parsed identically at compile time and by verification tools.
#![deny(unsafe_code)]
#![warn(missing_docs)]

use std::{io::Read as _, path::Path};

/// Maximum byte size of one `wire-contract.json` declaration.
pub const MAXIMUM_DECLARATION_BYTES: usize = 1024;

/// One independently versioned protocol owner.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Contract {
    /// Stable protocol name.
    pub name: String,
    /// Explicit semantic revision.
    pub version: u32,
}

impl Contract {
    /// Checks the same identity grammar as runtime peers.
    ///
    /// # Errors
    /// Returns an error for an invalid protocol name or zero version.
    pub fn validate(&self) -> Result<(), String> {
        validate_identity(self.name.as_bytes(), self.version).map_err(str::to_owned)
    }
}

const fn is_ws(byte: u8) -> bool {
    matches!(byte, b' ' | b'\t' | b'\n' | b'\r')
}

const fn skip_ws(bytes: &[u8], mut index: usize) -> usize {
    while index < bytes.len() && is_ws(bytes[index]) {
        index += 1;
    }
    index
}

const fn parse_plain_json_string(
    bytes: &[u8],
    mut index: usize,
) -> Result<(usize, usize, usize), &'static str> {
    if index >= bytes.len() || bytes[index] != b'"' {
        return Err("expected JSON string");
    }
    index += 1;
    let start = index;
    while index < bytes.len() {
        let byte = bytes[index];
        if byte == b'"' {
            return Ok((start, index, index + 1));
        }
        if byte == b'\\' || byte < 0x20 {
            return Err("invalid wire contract string");
        }
        index += 1;
    }
    Err("unterminated JSON string")
}

const fn parse_positive_u32(bytes: &[u8], mut index: usize) -> Result<(u32, usize), &'static str> {
    if index >= bytes.len() {
        return Err("expected positive integer version");
    }
    let first = bytes[index];
    if !matches!(first, b'1'..=b'9') {
        return Err("invalid wire contract identity");
    }
    let mut value: u32 = (first - b'0') as u32;
    index += 1;
    while index < bytes.len() && bytes[index].is_ascii_digit() {
        let digit = (bytes[index] - b'0') as u32;
        let Some(next) = value.checked_mul(10) else {
            return Err("wire contract version overflows u32");
        };
        let Some(next) = next.checked_add(digit) else {
            return Err("wire contract version overflows u32");
        };
        value = next;
        index += 1;
    }
    if index < bytes.len()
        && matches!(
            bytes[index],
            b'.' | b'e' | b'E' | b'+' | b'-' | b'0'..=b'9'
        )
    {
        return Err("invalid wire contract version");
    }
    Ok((value, index))
}

const fn slice_eq(bytes: &[u8], start: usize, end: usize, expected: &[u8]) -> bool {
    if end - start != expected.len() {
        return false;
    }
    let mut offset = 0;
    while offset < expected.len() {
        if bytes[start + offset] != expected[offset] {
            return false;
        }
        offset += 1;
    }
    true
}

const fn validate_identity(name: &[u8], version: u32) -> Result<(), &'static str> {
    if name.is_empty() || name.len() > 128 || !name[0].is_ascii_lowercase() || version == 0 {
        return Err("invalid wire contract identity");
    }
    let mut index = 0;
    while index < name.len() {
        let byte = name[index];
        if !(byte.is_ascii_lowercase()
            || byte.is_ascii_digit()
            || matches!(byte, b'.' | b'_' | b'-'))
        {
            return Err("invalid wire contract identity");
        }
        index += 1;
    }
    Ok(())
}

/// Parses and validates a closed `wire-contract.json` byte slice identically at
/// compile time and runtime.
///
/// # Errors
/// Rejects oversized, non-UTF-8, malformed, duplicate-field, unknown-field, or
/// out-of-bounds declarations.
pub const fn parse_wire_contract_bytes(bytes: &[u8]) -> Result<(&str, u32), &'static str> {
    if bytes.len() > MAXIMUM_DECLARATION_BYTES {
        return Err("wire declaration exceeds 1 KiB");
    }
    let Ok(text) = core::str::from_utf8(bytes) else {
        return Err("wire declaration must be valid UTF-8");
    };
    let bytes = text.as_bytes();
    let mut index = skip_ws(bytes, 0);
    if index >= bytes.len() || bytes[index] != b'{' {
        return Err("wire declaration must be a JSON object");
    }
    index = skip_ws(bytes, index + 1);
    if index >= bytes.len() || bytes[index] == b'}' {
        return Err("wire declaration missing required fields");
    }

    let mut name_span: Option<(usize, usize)> = None;
    let mut version: Option<u32> = None;

    loop {
        let Ok((key_start, key_end, after_key)) = parse_plain_json_string(bytes, index) else {
            return Err("invalid wire declaration key");
        };
        index = skip_ws(bytes, after_key);
        if index >= bytes.len() || bytes[index] != b':' {
            return Err("expected ':' in wire declaration");
        }
        index = skip_ws(bytes, index + 1);

        if slice_eq(bytes, key_start, key_end, b"name") {
            if name_span.is_some() {
                return Err("duplicate `name` field in wire declaration");
            }
            let Ok((val_start, val_end, after_val)) = parse_plain_json_string(bytes, index) else {
                return Err("invalid `name` value in wire declaration");
            };
            name_span = Some((val_start, val_end));
            index = after_val;
        } else if slice_eq(bytes, key_start, key_end, b"version") {
            if version.is_some() {
                return Err("duplicate `version` field in wire declaration");
            }
            let Ok((parsed_version, after_val)) = parse_positive_u32(bytes, index) else {
                return Err("invalid `version` value in wire declaration");
            };
            version = Some(parsed_version);
            index = after_val;
        } else {
            return Err("unknown field in wire declaration");
        }

        index = skip_ws(bytes, index);
        if index >= bytes.len() {
            return Err("unterminated wire declaration object");
        }
        if bytes[index] == b',' {
            index = skip_ws(bytes, index + 1);
            continue;
        }
        if bytes[index] == b'}' {
            index = skip_ws(bytes, index + 1);
            break;
        }
        return Err("expected ',' or '}' in wire declaration");
    }

    if index != bytes.len() {
        return Err("trailing tokens in wire declaration");
    }

    let (Some((name_start, name_end)), Some(version)) = (name_span, version) else {
        return Err("wire declaration missing `name` or `version`");
    };
    let name_bytes = bytes.split_at(name_end).0.split_at(name_start).1;
    if let Err(error) = validate_identity(name_bytes, version) {
        return Err(error);
    }
    let Ok(name) = core::str::from_utf8(name_bytes) else {
        return Err("wire contract name is not UTF-8");
    };
    Ok((name, version))
}

/// Compile-time helper for `include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/wire-contract.json"))`.
///
/// # Panics
/// Panics at compile time when the embedded `wire-contract.json` is invalid.
pub const fn parse_wire_contract_const(raw: &str) -> (&str, u32) {
    match parse_wire_contract_bytes(raw.as_bytes()) {
        Ok(parsed) => parsed,
        Err(_) => panic!("invalid wire-contract.json declaration"),
    }
}

/// Reads only the owner's bounded explicit declaration using the shared parser.
///
/// # Errors
/// Returns an error when the declaration cannot be read or is malformed or oversized.
pub fn read(root: &Path) -> Result<Contract, String> {
    let path = root.join("wire-contract.json");
    let mut bytes = Vec::new();
    std::fs::File::open(&path)
        .map_err(|e| format!("{}: {e}", path.display()))?
        .take(MAXIMUM_DECLARATION_BYTES as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| e.to_string())?;
    let (name, version) = parse_wire_contract_bytes(&bytes).map_err(str::to_owned)?;
    Ok(Contract {
        name: name.to_owned(),
        version,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn declaration_file_bounds_and_closed_fields() {
        let root = tempfile::tempdir().unwrap();
        assert!(read(root.path()).is_err());
        let path = root.path().join("wire-contract.json");
        let json = r#"{"name":"fixture.wire","version":1}"#;
        std::fs::write(&path, format!("{json: <1024}")).unwrap();
        assert_eq!(read(root.path()).unwrap().name, "fixture.wire");
        std::fs::write(&path, format!("{json: <1025}")).unwrap();
        assert!(read(root.path()).unwrap_err().contains("1 KiB"));
        for invalid in [
            r#"{"name":"fixture.wire","version":1,"extra":true}"#,
            r#"{"name":"fixture.wire","name":"fixture.wire","version":1}"#,
            r#"{"name":"fixture.wire","version":1,"version":2}"#,
            r#"{"name":"fixture.wire","version":01}"#,
            r#"{"name":"fixture.wire","version":1,} "#,
            r#"{"name":"fixture.wire"}"#,
            r#"{"version":1}"#,
            r#"{}"#,
            r#"{"name":"fixture.wire","version":1} trailing"#,
            r#"{"name":"fixture\u002ewire","version":1}"#,
        ] {
            assert!(
                parse_wire_contract_bytes(invalid.as_bytes()).is_err(),
                "expected rejection for {invalid}"
            );
        }
    }

    #[test]
    fn implementation_changes_do_not_change_identity() {
        let root = tempfile::tempdir().unwrap();
        std::fs::write(
            root.path().join("wire-contract.json"),
            br#"{"version": 2, "name": "rsi.test"}"#,
        )
        .unwrap();
        let before = read(root.path()).unwrap();
        assert_eq!(before.name, "rsi.test");
        assert_eq!(before.version, 2);
        std::fs::write(root.path().join("private.rs"), "arbitrary implementation").unwrap();
        std::fs::write(root.path().join("Cargo.lock"), "arbitrary dependencies").unwrap();
        assert_eq!(before, read(root.path()).unwrap());
    }

    #[test]
    fn identities_match_shared_corpus() {
        let cases: Vec<serde_json::Value> =
            serde_json::from_str(include_str!("../../protocol/descriptor-conformance.json"))
                .unwrap();
        for mut case in cases {
            let valid = case
                .as_object_mut()
                .unwrap()
                .remove("valid")
                .unwrap()
                .as_bool()
                .unwrap();
            let raw = serde_json::to_string(&case).unwrap();
            assert_eq!(
                parse_wire_contract_bytes(raw.as_bytes()).is_ok(),
                valid,
                "{raw}"
            );
        }
    }
}
