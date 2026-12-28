use serde::de::{DeserializeSeed, MapAccess, SeqAccess, Visitor};
use serde_json::{Number, Value};
use std::fmt;

/// Borrows the exact compact JSON bytes for single-node values with a fixed encoding.
pub fn fixed_json_encoding(value: &Value) -> Option<&'static [u8]> {
    match value {
        Value::Null => Some(b"null"),
        Value::Bool(true) => Some(b"true"),
        Value::Bool(false) => Some(b"false"),
        Value::String(text) if text.is_empty() => Some(b"\"\""),
        Value::Array(values) if values.is_empty() => Some(b"[]"),
        Value::Object(values) if values.is_empty() => Some(b"{}"),
        _ => None,
    }
}

/// Writes compact JSON and returns its encoded length.
///
/// # Errors
/// Stops on serialization or I/O failure or before exceeding `maximum` bytes.
/// Discard any prefix written on error.
pub fn write_bounded_compact_json(
    output: impl std::io::Write,
    value: &(impl serde::Serialize + ?Sized),
    maximum: usize,
) -> serde_json::Result<usize> {
    struct Bounded<W> {
        output: W,
        remaining: usize,
    }
    impl<W: std::io::Write> std::io::Write for Bounded<W> {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            if bytes.len() > self.remaining {
                return Err(std::io::Error::other("encoded JSON exceeds its byte limit"));
            }
            self.output.write_all(bytes)?;
            self.remaining -= bytes.len();
            Ok(bytes.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            self.output.flush()
        }
    }
    let mut writer = Bounded {
        output,
        remaining: maximum,
    };
    serde_json::to_writer(&mut writer, value)?;
    Ok(maximum - writer.remaining)
}

/// Decodes one ordered JSON value and rejects repeated decoded keys.
/// The caller bounds the input bytes and decides which exact decimal
/// representations (including integers outside i64/u64) it accepts.
///
/// # Errors
/// Rejects malformed or trailing data, a duplicate key, a value beyond the
/// depth or node limits, or a decimal rejected by the caller.
pub fn decode_unique_json(
    bytes: &[u8],
    max_depth: usize,
    max_values: usize,
    check_decimal: fn(&Number) -> Result<(), String>,
) -> serde_json::Result<Value> {
    let mut deserializer = serde_json::Deserializer::from_slice(bytes);
    let mut remaining = max_values;
    let value = StrictValueSeed {
        depth: 0,
        max_depth,
        remaining: &mut remaining,
        check_decimal,
    }
    .deserialize(&mut deserializer)?;
    deserializer.end()?;
    Ok(value)
}

struct StrictValueSeed<'budget> {
    depth: usize,
    max_depth: usize,
    remaining: &'budget mut usize,
    check_decimal: fn(&Number) -> Result<(), String>,
}

impl<'de> DeserializeSeed<'de> for StrictValueSeed<'_> {
    type Value = Value;

    fn deserialize<D>(self, deserializer: D) -> Result<Self::Value, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        if self.depth > self.max_depth {
            return Err(serde::de::Error::custom("JSON depth limit"));
        }
        if *self.remaining == 0 {
            return Err(serde::de::Error::custom("JSON value limit"));
        }
        *self.remaining -= 1;
        deserializer.deserialize_any(self)
    }
}

impl<'de> Visitor<'de> for StrictValueSeed<'_> {
    type Value = Value;

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("one bounded JSON value")
    }

    fn visit_unit<E>(self) -> Result<Self::Value, E> {
        Ok(Value::Null)
    }

    fn visit_bool<E>(self, value: bool) -> Result<Self::Value, E> {
        Ok(Value::Bool(value))
    }

    fn visit_i64<E>(self, value: i64) -> Result<Self::Value, E> {
        Ok(Value::Number(value.into()))
    }

    fn visit_u64<E>(self, value: u64) -> Result<Self::Value, E> {
        Ok(Value::Number(value.into()))
    }

    fn visit_str<E>(self, value: &str) -> Result<Self::Value, E> {
        Ok(Value::String(value.into()))
    }

    fn visit_seq<A>(self, mut sequence: A) -> Result<Self::Value, A::Error>
    where
        A: SeqAccess<'de>,
    {
        let mut values = Vec::new();
        while let Some(value) = sequence.next_element_seed(StrictValueSeed {
            depth: self.depth + 1,
            remaining: self.remaining,
            ..self
        })? {
            values.push(value);
        }
        Ok(Value::Array(values))
    }

    fn visit_map<A>(self, mut map: A) -> Result<Self::Value, A::Error>
    where
        A: MapAccess<'de>,
    {
        let mut values = serde_json::Map::new();
        while let Some(key) = map.next_key::<String>()? {
            // Mirror serde_json::Value's arbitrary_precision discriminator.
            // This synthetic map carries one scalar, with no child node.
            if values.is_empty() && key == "$serde_json::private::Number" {
                let number = map
                    .next_value::<String>()?
                    .parse::<Number>()
                    .map_err(serde::de::Error::custom)?;
                (self.check_decimal)(&number).map_err(serde::de::Error::custom)?;
                return Ok(Value::Number(number));
            }
            let slot = match values.entry(key) {
                serde_json::map::Entry::Vacant(slot) => slot,
                serde_json::map::Entry::Occupied(_) => {
                    return Err(serde::de::Error::custom("duplicate JSON key"));
                }
            };
            slot.insert(map.next_value_seed(StrictValueSeed {
                depth: self.depth + 1,
                remaining: self.remaining,
                ..self
            })?);
        }
        Ok(Value::Object(values))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fixed_encodings_match_the_compact_writer() {
        use serde_json::json;
        for value in [
            Value::Null,
            json!(true),
            json!(false),
            json!(""),
            json!([]),
            json!({}),
        ] {
            assert_eq!(
                fixed_json_encoding(&value).unwrap(),
                serde_json::to_vec(&value).unwrap()
            );
        }
        for value in [json!(0), json!(" "), json!([null]), json!({"": null})] {
            assert!(fixed_json_encoding(&value).is_none());
        }
    }

    #[test]
    fn compact_writer_enforces_wire_bytes_and_propagates_sink_errors() {
        let value = serde_json::json!({"quoted": ["\u{1}", "\\", "\"", "🌲"]});
        let encoded = serde_json::to_vec(&value).unwrap();
        let size = encoded.len();
        let mut bytes = Vec::new();
        assert_eq!(
            write_bounded_compact_json(&mut bytes, &value, size).unwrap(),
            size
        );
        assert_eq!(bytes, encoded);
        bytes.clear();
        assert!(write_bounded_compact_json(&mut bytes, &value, size - 1).is_err());
        assert!(bytes.len() < size && encoded.starts_with(&bytes));
        let mut short = [0u8; 5];
        assert!(write_bounded_compact_json(&mut short[..], &value, size).is_err());
        assert_eq!(short, encoded[..short.len()]);
    }

    #[test]
    fn values_consume_the_same_limits_across_key_and_number_encodings() {
        let parse = |bytes: &[u8]| decode_unique_json(bytes, 1, 2, |_| Ok(()));
        assert_eq!(
            parse(br#"{"a":1.50}"#).unwrap().to_string(),
            r#"{"a":1.50}"#
        );
        assert!(parse(br#"{"a":1,"b":2}"#).is_err());
        assert!(parse(b"[[]]").is_ok());
        assert!(parse(b"[[0]]").is_err());
        assert!(parse(b"1 true").is_err());
        assert!(decode_unique_json(br#"{"a":1,"\u0061":2}"#, 2, 4, |_| Ok(())).is_err());
        assert!(decode_unique_json(b"1.50", 0, 1, |_| Err("decimal rejected".into())).is_err());
        assert!(decode_unique_json(b"null", 0, 0, |_| Ok(())).is_err());
    }
}
