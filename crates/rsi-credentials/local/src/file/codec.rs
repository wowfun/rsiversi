use super::{CredentialRef, CredentialsError, Failure, Result, SecretValue};
use serde::{Deserialize, Serialize, Serializer};
use std::{
    collections::BTreeMap,
    io::{self, BufWriter, Read, Write},
};
use zeroize::{Zeroize, Zeroizing};
const MAX_BYTES: usize = 4 * 1024 * 1024;
const MAX_ENTRIES: usize = 4096;
pub(super) type Entries = BTreeMap<CredentialRef, SecretValue>;
fn failure(kind: Failure) -> CredentialsError {
    CredentialsError::Store(kind)
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Document {
    version: u32,
    entries: Vec<Entry>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Entry {
    reference: CredentialRef,
    #[serde(deserialize_with = "secret")]
    secret: SecretValue,
}
fn secret<'de, D: serde::Deserializer<'de>>(
    decoder: D,
) -> std::result::Result<SecretValue, D::Error> {
    SecretValue::new(String::deserialize(decoder)?).map_err(serde::de::Error::custom)
}
pub(super) fn read_document(
    mut file: impl Read,
    length: u64,
    map_io: impl Fn(io::Error) -> CredentialsError,
) -> Result<Entries> {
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

fn decode(bytes: &[u8]) -> Result<Entries> {
    let document: Document =
        serde_json::from_slice(bytes).map_err(|_| failure(Failure::Corrupt))?;
    if document.version != 1 {
        return Err(failure(Failure::Corrupt));
    }
    if document.entries.len() > MAX_ENTRIES {
        return Err(failure(Failure::TooLarge));
    }
    let mut entries = Entries::new();
    for entry in document.entries {
        if entries.insert(entry.reference, entry.secret).is_some() {
            return Err(failure(Failure::Corrupt));
        }
    }
    Ok(entries)
}
#[derive(Serialize)]
struct EncodedDocument<'a> {
    version: u32,
    #[serde(serialize_with = "encode_entries")]
    entries: &'a Entries,
}
#[derive(Serialize)]
struct EncodedEntry<'a> {
    reference: &'a CredentialRef,
    secret: &'a str,
}
fn encode_entries<S: Serializer>(
    entries: &Entries,
    serializer: S,
) -> std::result::Result<S::Ok, S::Error> {
    serializer.collect_seq(entries.iter().map(|(reference, secret)| EncodedEntry {
        reference,
        secret: secret.expose_secret(),
    }))
}

pub(super) fn encode(
    entries: &Entries,
    destination: &mut impl Write,
    map_io: impl FnOnce(io::Error) -> CredentialsError,
) -> Result<()> {
    if entries.len() > MAX_ENTRIES {
        return Err(failure(Failure::TooLarge));
    }
    let mut output = BoundedWriter {
        writer: BufWriter::new(destination),
        remaining: MAX_BYTES,
    };
    let document = EncodedDocument {
        version: 1,
        entries,
    };
    let result = serde_json::to_writer(&mut output, &document)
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
        assert!(read(length).unwrap().is_empty());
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
    fn escaped_secrets_round_trip_and_stop_at_the_document_limit() {
        let mut entries = Entries::new();
        let value =
            SecretValue::new("\u{1}".repeat(rsi_credentials_protocol::MAXIMUM_SECRET_BYTES))
                .unwrap();
        let first = CredentialRef::new("fixture.provider", "first").unwrap();
        entries.insert(first.clone(), value.clone());
        let mut bytes = vec![];
        encode(&entries, &mut bytes, |_| failure(Failure::Io)).unwrap();
        assert_eq!(
            decode(&bytes).unwrap()[&first].expose_secret(),
            value.expose_secret()
        );

        for index in 0..10 {
            entries.insert(
                CredentialRef::new("fixture.provider", index.to_string()).unwrap(),
                value.clone(),
            );
        }
        bytes.clear();
        assert_eq!(
            encode(&entries, &mut bytes, |_| failure(Failure::Io)),
            Err(failure(Failure::TooLarge))
        );
        assert!(bytes.len() <= MAX_BYTES);
    }
}
