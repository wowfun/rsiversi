use serde::Serialize;
use serde::de::{DeserializeSeed, MapAccess, SeqAccess, Visitor};
use serde_json::{Number, Value};
use std::fmt;

/// Borrowed JSON with recursively sorted object keys and original array order.
/// Callers admit the value's nesting, size and number policy before serialization.
#[derive(Clone, Copy, Debug)]
pub struct SortedJson<'a>(pub &'a Value);

impl Serialize for SortedJson<'_> {
    fn serialize<S: serde::Serializer>(
        &self,
        serializer: S,
    ) -> std::result::Result<S::Ok, S::Error> {
        match self.0 {
            Value::Array(values) => serializer.collect_seq(values.iter().map(SortedJson)),
            Value::Object(map) => {
                let entries = map.iter().map(|(key, value)| (key, SortedJson(value)));
                if map.keys().is_sorted() {
                    return serializer.collect_map(entries);
                }
                let mut entries: smallvec::SmallVec<[_; 4]> = entries.collect();
                entries.sort_unstable_by_key(|&(key, _)| key);
                serializer.collect_map(entries)
            }
            scalar => scalar.serialize(serializer),
        }
    }
}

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

/// Compact JSON width of each UTF-8 byte inside a quoted string. Only ASCII can expand.
pub const JSON_ESCAPE_WIDTHS: [u8; 256] = {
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
        JSON_ESCAPE_WIDTHS[ch as usize] as usize
    } else {
        ch.len_utf8()
    }
}

/// Compact JSON bytes including both quotes, saturating on overflow.
#[must_use]
pub fn json_escaped_str_len(text: &str) -> usize {
    // Four independent lookups keep the size-optimized build from
    // serializing every byte behind an overflow check.
    fn width(byte: u8) -> usize {
        usize::from(JSON_ESCAPE_WIDTHS[usize::from(byte)])
    }
    // Each byte contributes at most six, so these partial sums fit.
    text.as_bytes()
        .chunks(usize::MAX / 6)
        .fold(2, |len, bytes| {
            let (groups, tail) = bytes.as_chunks::<4>();
            let total: usize = groups
                .iter()
                .map(|&[a, b, c, d]| width(a) + width(b) + width(c) + width(d))
                .sum();
            len.saturating_add(total + tail.iter().copied().map(width).sum::<usize>())
        })
}

/// Rejection while inspecting an already parsed JSON tree.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JsonValueError<E> {
    /// A child would exceed the maximum nesting depth.
    TooDeep,
    /// The root and its descendants exceed the node limit.
    TooManyNodes,
    /// The owning protocol rejected a number.
    Number(E),
}

/// Checks a borrowed tree and returns the node count and compact byte count.
/// The root has depth zero. Keys count toward bytes only. With no byte limit,
/// skips measurement and returns zero bytes. Above a supplied limit, the byte
/// count only indicates overflow. Use `Some(usize::MAX)` for a saturating length.
///
/// # Errors
/// Returns the first structure or number error in document order.
pub fn inspect_json<E>(
    value: &Value,
    max_depth: usize,
    max_nodes: usize,
    max_bytes: Option<usize>,
    check_number: impl Fn(&Number) -> Result<(), E>,
) -> Result<(usize, usize), JsonValueError<E>> {
    let mut walk = JsonWalk {
        max_depth,
        max_nodes,
        nodes: 0,
        max_bytes: max_bytes.unwrap_or_default(),
        bytes: 0,
        check_number,
    };
    if max_bytes.is_some() {
        walk.visit::<true>(value)?;
    } else {
        walk.visit::<false>(value)?;
    }
    Ok((walk.nodes, walk.bytes))
}

struct JsonWalk<F> {
    max_depth: usize,
    max_nodes: usize,
    nodes: usize,
    max_bytes: usize,
    bytes: usize,
    check_number: F,
}

impl<E, F: Fn(&Number) -> Result<(), E>> JsonWalk<F> {
    fn quoted(&self, text: &str) -> usize {
        if text.len() > self.max_bytes.saturating_sub(self.bytes) {
            usize::MAX
        } else {
            json_escaped_str_len(text)
        }
    }

    fn visit<const MEASURE: bool>(&mut self, mut value: &Value) -> Result<(), JsonValueError<E>> {
        enum Children<'a> {
            Array(std::slice::Iter<'a, Value>),
            Object(serde_json::map::Iter<'a>),
        }
        // Save only siblings still to visit. Last children need no return frame.
        let mut parents = smallvec::SmallVec::<[(usize, Children<'_>); 4]>::new();
        let mut depth = 0;
        loop {
            if depth > self.max_depth {
                return Err(JsonValueError::TooDeep);
            }
            if self.nodes == self.max_nodes {
                return Err(JsonValueError::TooManyNodes);
            }
            self.nodes += 1;
            if let Value::Number(number) = value {
                (self.check_number)(number).map_err(JsonValueError::Number)?;
            }
            if MEASURE {
                self.bytes = self.bytes.saturating_add(match value {
                    Value::Null | Value::Bool(true) => 4,
                    Value::Bool(false) => 5,
                    Value::Number(number) => number.as_str().len(),
                    Value::String(text) => self.quoted(text),
                    Value::Array(items) => 2 + items.len().saturating_sub(1),
                    Value::Object(items) => 2 + items.len().saturating_sub(1),
                });
            }
            let (level, mut entries) = match value {
                Value::Array(items) if !items.is_empty() => {
                    (depth + 1, Children::Array(items.iter()))
                }
                Value::Object(items) if !items.is_empty() => {
                    (depth + 1, Children::Object(items.iter()))
                }
                _ => match parents.pop() {
                    Some(parent) => parent,
                    None => return Ok(()),
                },
            };
            let (child, more) = match &mut entries {
                Children::Array(items) => {
                    (items.next().expect("nonempty siblings"), items.len() != 0)
                }
                Children::Object(items) => {
                    let (key, child) = items.next().expect("nonempty siblings");
                    if MEASURE {
                        self.bytes = self
                            .bytes
                            .saturating_add(self.quoted(key))
                            .saturating_add(1);
                    }
                    (child, items.len() != 0)
                }
            };
            value = child;
            depth = level;
            if more {
                parents.push((level, entries));
            }
        }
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
    fn sorted_view_preserves_arrays_and_the_borrowed_document() {
        let value =
            serde_json::json!({"z":[{"界":0,"a":"line\n","e":true,"c":null,"b":-8},3], "a":1});
        let original = serde_json::to_vec(&value).unwrap();
        let mut expected = value.clone();
        expected.sort_all_objects();
        assert_eq!(
            serde_json::to_vec(&SortedJson(&value)).unwrap(),
            serde_json::to_vec(&expected).unwrap()
        );
        assert_eq!(serde_json::to_vec(&value).unwrap(), original);
    }

    #[test]
    fn deeply_nested_inspection_keeps_the_call_stack_bounded() {
        std::thread::Builder::new()
            .stack_size(64 * 1024)
            .spawn(|| {
                const DEPTH: usize = 2048;
                let mut tree = Value::Null;
                for _ in 0..DEPTH {
                    tree = Value::Array(vec![tree, Value::Null]);
                }
                let measured =
                    inspect_json(
                        &tree,
                        DEPTH,
                        DEPTH * 2 + 1,
                        Some(16384),
                        |_| Ok::<_, ()>(()),
                    );
                while let Value::Array(mut children) = tree {
                    tree = children.swap_remove(0);
                }
                assert_eq!(measured, Ok((DEPTH * 2 + 1, 7 * DEPTH + 4)));
            })
            .unwrap()
            .join()
            .unwrap();
    }

    #[test]
    fn measured_values_match_wire_bytes_and_keep_structure_error_order() {
        for len in 0..=9 {
            let text = format!("汉{}🙂", "\u{1f}\n\"\\".repeat(len));
            for end in text.char_indices().map(|(index, _)| index) {
                let prefix = &text[..end];
                assert_eq!(
                    json_escaped_str_len(prefix),
                    serde_json::to_vec(prefix).unwrap().len()
                );
            }
        }
        let key: String = (0..=127).map(char::from).collect();
        for c in key.chars().chain("汉🙂".chars()) {
            let width = c
                .to_string()
                .bytes()
                .map(|b| usize::from(JSON_ESCAPE_WIDTHS[usize::from(b)]))
                .sum::<usize>();
            assert_eq!(width + 2, serde_json::to_vec(&c).unwrap().len());
        }
        let mut value = serde_json::json!([null, false, true, [], {}, "汉\n🙂\\\""]);
        value
            .as_array_mut()
            .unwrap()
            .push(serde_json::from_str("-1.2500e12").unwrap());
        let tree = Value::Object([(key, value)].into_iter().collect());
        let bytes = serde_json::to_vec(&tree).unwrap().len();
        let inspect =
            |depth, nodes, maximum| inspect_json(&tree, depth, nodes, maximum, |_| Ok::<_, ()>(()));
        assert_eq!(inspect(2, 9, Some(bytes)), Ok((9, bytes)));
        assert_eq!(inspect(2, 9, None), Ok((9, 0)));
        assert!(inspect(2, 9, Some(bytes - 1)).unwrap().1 >= bytes);
        assert_eq!(inspect(1, 2, Some(0)), Err(JsonValueError::TooDeep));
        assert_eq!(inspect(2, 8, Some(0)), Err(JsonValueError::TooManyNodes));
        assert_eq!(
            inspect_json(&tree, 2, 9, Some(1), |_| Err("decimal")),
            Err(JsonValueError::Number("decimal"))
        );
    }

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
