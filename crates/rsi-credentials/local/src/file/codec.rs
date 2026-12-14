use super::{CredentialRef, CredentialsError, Failure, Result, SecretValue};
use serde::{Deserialize, Serialize, Serializer};
use std::io::{self, BufWriter, Read, Write};
use zeroize::{Zeroize, Zeroizing};
const MAX_BYTES: usize = 4 * 1024 * 1024;
const MAX_ENTRIES: usize = 4096;
fn failure(kind: Failure) -> CredentialsError {
    CredentialsError::Store(kind)
}
#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Document {
    version: u32,
    entries: Vec<Entry>,
}
#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Entry {
    reference: CredentialRef,
    #[serde(deserialize_with = "secret", serialize_with = "write_secret")]
    secret: SecretValue,
}
fn secret<'de, D: serde::Deserializer<'de>>(
    decoder: D,
) -> std::result::Result<SecretValue, D::Error> {
    SecretValue::new(String::deserialize(decoder)?).map_err(serde::de::Error::custom)
}
fn write_secret<S: Serializer>(
    value: &SecretValue,
    serializer: S,
) -> std::result::Result<S::Ok, S::Error> {
    serializer.serialize_str(value.expose_secret())
}

impl Document {
    pub(super) fn empty() -> Self {
        Self {
            version: 1,
            entries: Vec::new(),
        }
    }

    fn find(&self, reference: &CredentialRef) -> std::result::Result<usize, usize> {
        self.entries
            .binary_search_by(|entry| entry.reference.cmp(reference))
    }

    pub(super) fn contains(&self, reference: &CredentialRef) -> bool {
        self.find(reference).is_ok()
    }

    pub(super) fn take(mut self, reference: &CredentialRef) -> Option<SecretValue> {
        let index = self.find(reference).ok()?;
        Some(self.entries.swap_remove(index).secret)
    }

    pub(super) fn change(
        &mut self,
        reference: &CredentialRef,
        value: Option<SecretValue>,
    ) -> Result<bool> {
        match (self.find(reference), value) {
            (Ok(index), Some(secret)) => self.entries[index].secret = secret,
            (Ok(index), None) => {
                self.entries.remove(index);
            }
            (Err(index), Some(secret)) => {
                if self.entries.len() == MAX_ENTRIES {
                    return Err(failure(Failure::TooLarge));
                }
                self.entries.insert(
                    index,
                    Entry {
                        reference: reference.clone(),
                        secret,
                    },
                );
            }
            (Err(_), None) => return Ok(false),
        }
        Ok(true)
    }
}

pub(super) fn read_document(
    mut file: impl Read,
    length: u64,
    map_io: impl Fn(io::Error) -> CredentialsError,
) -> Result<Document> {
    let size = usize::try_from(length)
        .ok()
        .filter(|&size| size <= MAX_BYTES)
        .ok_or_else(|| failure(Failure::TooLarge))?;
    let mut bytes = Zeroizing::new(vec![0; size]);
    file.read_exact(&mut bytes).map_err(&map_io)?;
    let mut extra = Zeroizing::new([0u8; 1]);
    if file.read(&mut *extra).map_err(map_io)? != 0 {
        return Err(failure(Failure::Corrupt));
    }
    decode(&bytes)
}

fn decode(bytes: &[u8]) -> Result<Document> {
    let mut document: Document =
        serde_json::from_slice(bytes).map_err(|_| failure(Failure::Corrupt))?;
    if document.version != 1 {
        return Err(failure(Failure::Corrupt));
    }
    if document.entries.len() > MAX_ENTRIES {
        return Err(failure(Failure::TooLarge));
    }
    document
        .entries
        .sort_unstable_by(|a, b| a.reference.cmp(&b.reference));
    if document
        .entries
        .windows(2)
        .any(|pair| pair[0].reference == pair[1].reference)
    {
        return Err(failure(Failure::Corrupt));
    }
    Ok(document)
}

pub(super) fn encode(
    document: &Document,
    destination: &mut impl Write,
    map_io: impl FnOnce(io::Error) -> CredentialsError,
) -> Result<()> {
    let mut output = BoundedWriter {
        writer: BufWriter::new(destination),
        remaining: MAX_BYTES,
    };
    let result = serde_json::to_writer(&mut output, document)
        .map_err(io::Error::from)
        .and_then(|()| output.flush());
    let (_, buffer) = output.writer.into_parts();
    buffer
        .unwrap_or_else(io::WriterPanicked::into_inner)
        .zeroize();
    result.map_err(|error| {
        if error.kind() == io::ErrorKind::FileTooLarge {
            failure(Failure::TooLarge)
        } else {
            map_io(error)
        }
    })
}

struct BoundedWriter<W: Write> {
    writer: BufWriter<W>,
    remaining: usize,
}
impl<W: Write> Write for BoundedWriter<W> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if bytes.len() > self.remaining {
            return Err(io::ErrorKind::FileTooLarge.into());
        }
        let count = self.writer.write(bytes)?;
        self.remaining -= count;
        Ok(count)
    }
    fn flush(&mut self) -> io::Result<()> {
        self.writer.flush()
    }
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_validated_file_length_bounds_the_whole_read() {
        let input = br#"{"version":1,"entries":[]}"#;
        let length = input.len() as u64;
        let read = |length| read_document(&input[..], length, |_| failure(Failure::Io));
        assert!(read(length).unwrap().entries.is_empty());
        assert!(matches!(
            read(length - 1),
            Err(CredentialsError::Store(Failure::Corrupt))
        ));
        assert!(matches!(
            read(length + 1),
            Err(CredentialsError::Store(Failure::Io))
        ));
        assert!(matches!(
            read(u64::MAX),
            Err(CredentialsError::Store(Failure::TooLarge))
        ));
    }

    #[test]
    fn unordered_records_are_distinct_by_owner_and_republished_in_order() {
        let original = br#"{"version":1,"entries":[
            {"reference":{"owner":"z","slot":"s"},"secret":"one"},
            {"reference":{"owner":"a","slot":"s"},"secret":"two"},
            {"reference":{"owner":"a","slot":"t"},"secret":"three"}]}"#;
        let mut doc = decode(original).unwrap();
        let key = |owner, slot| CredentialRef::new(owner, slot).unwrap();
        let replacement = SecretValue::new("new").unwrap();
        assert!(
            doc.change(&key("a", "s"), Some(replacement.clone()))
                .unwrap()
        );
        assert!(!doc.change(&key("a", "missing"), None).unwrap());
        assert!(doc.change(&key("a", "t"), None).unwrap());
        assert!(doc.change(&key("b", "s"), Some(replacement)).unwrap());
        let mut bytes = Vec::new();
        encode(&doc, &mut bytes, |_| failure(Failure::Io)).unwrap();
        let decoded = decode(&bytes).unwrap();
        assert_eq!(decoded.take(&key("z", "s")).unwrap().expose_secret(), "one");
        let value: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        let records = value["entries"].as_array().unwrap();
        assert_eq!(records.len(), 3);
        for (row, owner) in records.iter().zip(["a", "b", "z"]) {
            assert_eq!(row["reference"]["owner"], owner);
            assert_eq!(row["reference"]["slot"], "s");
        }
        let duplicate = br#"{"version":1,"entries":[
            {"reference":{"owner":"z","slot":"s"},"secret":"x"},
            {"reference":{"owner":"a","slot":"s"},"secret":"y"},
            {"reference":{"owner":"z","slot":"s"},"secret":"z"}]}"#;
        assert!(matches!(
            decode(duplicate),
            Err(CredentialsError::Store(Failure::Corrupt))
        ));
    }

    #[test]
    fn escaped_secrets_round_trip_and_stop_at_the_document_limit() {
        let mut entries = Document::empty();
        let value =
            SecretValue::new("\u{1}".repeat(rsi_credentials_protocol::MAXIMUM_SECRET_BYTES))
                .unwrap();
        let first = CredentialRef::new("fixture.provider", "first").unwrap();
        entries.change(&first, Some(value.clone())).unwrap();
        let mut bytes = vec![];
        encode(&entries, &mut bytes, |_| failure(Failure::Io)).unwrap();
        assert_eq!(
            decode(&bytes)
                .unwrap()
                .take(&first)
                .unwrap()
                .expose_secret(),
            value.expose_secret()
        );

        for index in 0..10 {
            entries
                .change(
                    &CredentialRef::new("fixture.provider", index.to_string()).unwrap(),
                    Some(value.clone()),
                )
                .unwrap();
        }
        bytes.clear();
        assert_eq!(
            encode(&entries, &mut bytes, |_| failure(Failure::Io)),
            Err(failure(Failure::TooLarge))
        );
        assert!(bytes.len() <= MAX_BYTES);
    }
}
