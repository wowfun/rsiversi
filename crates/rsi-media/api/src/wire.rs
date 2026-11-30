use rsi_api_protocol::{
    ApiError, ByteBudget, OperationClass, OperationEffect, OperationId, OperationSpec,
    RequestEncoding, RetainedBytes,
};
use rsi_media_protocol::{
    FilePublishOptions, MAXIMUM_FILE_ATTACHMENT_BYTES, MAXIMUM_IMAGE_DESCRIPTOR_BYTES, MediaError,
    MediaId, MediaRef, StoredMedia,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};

#[derive(Clone, Copy, Debug)]
/// Owner-defined operations for explicit capability discovery.
pub enum Operation {
    /// Import operation.
    Import,
    /// Read operation.
    Read,
    /// Verbatim file publication operation.
    PublishFile,
}
impl Operation {
    /// All operation identities owned by this protocol.
    pub const ALL: [Self; 3] = [Self::Import, Self::Read, Self::PublishFile];
    /// Local request and response policy for this operation.
    ///
    /// # Panics
    /// Panics if a built-in operation identity is invalid.
    pub fn spec(self) -> OperationSpec {
        let (name, version, effect, encoding, input, output) = match self {
            Self::Import => (
                "import",
                2,
                OperationEffect::Mutation,
                RequestEncoding::Binary,
                64 * 1024 * 1024,
                1024,
            ),
            Self::Read => (
                "read",
                1,
                OperationEffect::Read,
                RequestEncoding::Json,
                1024,
                usize::try_from(MAXIMUM_IMAGE_DESCRIPTOR_BYTES).expect("canonical image bound")
                    + 1024,
            ),
            Self::PublishFile => (
                "publish-file",
                1,
                OperationEffect::Mutation,
                RequestEncoding::Binary,
                usize::try_from(MAXIMUM_FILE_ATTACHMENT_BYTES).expect("verbatim file bound") + 1024,
                1024,
            ),
        };
        OperationSpec {
            protocol: rsi_api_protocol::wire_contract!(),
            access: rsi_api_protocol::OperationAccess::Authenticated,
            id: OperationId::new("media", name, version).expect("constant operation"),
            class: OperationClass::Data,
            effect,
            encoding,
            maximum_request_bytes: input,
            maximum_response_bytes: output,
        }
    }
}

pub(crate) fn import_frame(
    budget: &ByteBudget,
    source: &[u8],
    options: &rsi_media_protocol::ImageImportOptions,
) -> rsi_media_protocol::Result<RetainedBytes> {
    options.validate()?;
    if source.is_empty() || source.len() > 64 * 1024 * 1024 {
        return Err(MediaError::InvalidInput(
            "API Media source must contain 1 byte through 64 MiB".into(),
        ));
    }
    let header = serde_json::to_vec(options)
        .map_err(|_| MediaError::InvalidInput("invalid Media import options".into()))?;
    let length = 2 + header.len() + source.len();
    if length > 64 * 1024 * 1024 {
        return Err(MediaError::InvalidInput(
            "API Media import frame exceeds 64 MiB".into(),
        ));
    }
    let reservation = budget.reserve(length).map_err(MediaError::Api)?;
    let mut frame = Vec::with_capacity(length);
    frame.extend_from_slice(
        &u16::try_from(header.len())
            .expect("bounded import options")
            .to_be_bytes(),
    );
    frame.extend_from_slice(&header);
    frame.extend_from_slice(source);
    reservation.retain_vec(frame).map_err(MediaError::Api)
}

pub(crate) fn parse_import(
    frame: &bytes::Bytes,
) -> rsi_api_protocol::Result<(bytes::Bytes, rsi_media_protocol::ImageImportOptions)> {
    let invalid = || ApiError::Invalid("invalid Media import frame".into());
    let prefix: [u8; 2] = frame
        .get(..2)
        .ok_or_else(invalid)?
        .try_into()
        .map_err(|_| invalid())?;
    let length = usize::from(u16::from_be_bytes(prefix));
    if length == 0 || length > 1024 || frame.len() <= length + 2 || frame.len() > 64 * 1024 * 1024 {
        return Err(invalid());
    }
    let options: rsi_media_protocol::ImageImportOptions =
        serde_json::from_slice(&frame[2..length + 2]).map_err(|_| invalid())?;
    options.validate().map_err(|_| invalid())?;
    Ok((frame.slice(length + 2..), options))
}

pub(crate) fn publish_file_frame(
    budget: &ByteBudget,
    source: &[u8],
    options: &FilePublishOptions,
) -> rsi_media_protocol::Result<RetainedBytes> {
    options.validate()?;
    let max_file = usize::try_from(MAXIMUM_FILE_ATTACHMENT_BYTES).expect("32 MiB");
    if source.len() > max_file {
        return Err(MediaError::InvalidInput(
            "verbatim file exceeds 32 MiB maximum".into(),
        ));
    }
    let header = serde_json::to_vec(options)
        .map_err(|_| MediaError::InvalidInput("invalid file publish options".into()))?;
    if header.is_empty() || header.len() > 1022 {
        return Err(MediaError::InvalidInput(
            "file publish options exceed 1 KiB".into(),
        ));
    }
    let length = 2 + header.len() + source.len();
    let reservation = budget.reserve(length).map_err(MediaError::Api)?;
    let mut frame = Vec::with_capacity(length);
    frame.extend_from_slice(
        &u16::try_from(header.len())
            .expect("bounded file publish options")
            .to_be_bytes(),
    );
    frame.extend_from_slice(&header);
    frame.extend_from_slice(source);
    reservation.retain_vec(frame).map_err(MediaError::Api)
}

pub(crate) fn parse_publish_file(
    frame: &bytes::Bytes,
) -> rsi_api_protocol::Result<(bytes::Bytes, FilePublishOptions)> {
    let invalid = || ApiError::Invalid("invalid Media publish-file frame".into());
    let prefix: [u8; 2] = frame
        .get(..2)
        .ok_or_else(invalid)?
        .try_into()
        .map_err(|_| invalid())?;
    let length = usize::from(u16::from_be_bytes(prefix));
    let max_file = usize::try_from(MAXIMUM_FILE_ATTACHMENT_BYTES).expect("32 MiB");
    if length == 0 || length > 1022 || frame.len() < length + 2 {
        return Err(invalid());
    }
    let payload = frame.slice(length + 2..);
    if payload.len() > max_file {
        return Err(invalid());
    }
    let options: FilePublishOptions =
        serde_json::from_slice(&frame[2..length + 2]).map_err(|_| invalid())?;
    options.validate().map_err(|_| invalid())?;
    Ok((payload, options))
}
#[derive(Deserialize, Serialize)]
#[serde(tag = "code", rename_all = "snake_case", deny_unknown_fields)]
pub(crate) enum Failure {
    Unsupported,
    Invalid,
    Capacity,
    Codec,
    NotFound { id: MediaId },
    Corrupt,
}
pub(crate) fn map_failure(error: MediaError) -> rsi_api_protocol::Result<Failure> {
    Ok(match error {
        MediaError::Api(error) => return Err(error),
        MediaError::Unsupported(_) => Failure::Unsupported,
        MediaError::Io(_) => return Err(ApiError::Backend("Media backend failed".into())),
        MediaError::InvalidInput(_) => Failure::Invalid,
        MediaError::AdmissionFull(_) => Failure::Capacity,
        MediaError::Codec(_) => Failure::Codec,
        MediaError::NotFound(id) => Failure::NotFound { id },
        MediaError::Corrupt(_) => Failure::Corrupt,
    })
}
impl Failure {
    pub fn into_error(self) -> MediaError {
        match self {
            Self::Unsupported => MediaError::Unsupported("remote backend capability".into()),
            Self::Invalid => MediaError::InvalidInput("remote Media rejected input".into()),
            Self::Capacity => MediaError::AdmissionFull("remote Media admission".into()),
            Self::Codec => MediaError::Codec("remote Media codec rejected source".into()),
            Self::NotFound { id } => MediaError::NotFound(id),
            Self::Corrupt => MediaError::Corrupt("remote Media object is corrupt".into()),
        }
    }
}
pub(crate) fn validate_body(
    reference: &MediaRef,
    stored: &StoredMedia,
) -> rsi_media_protocol::Result<()> {
    if stored.reference != *reference
        || stored.bytes.len() as u64 != reference.bytes
        || hex::encode(Sha256::digest(&stored.bytes)) != reference.id.as_str()
    {
        return Err(MediaError::Corrupt(
            "Media body differs from exact reference".into(),
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn import_source_slice_keeps_the_exact_frame_reservation() {
        let source = b"source bytes";
        let options = rsi_media_protocol::ImageImportOptions {
            source_mime: Some("image/png".into()),
            ..Default::default()
        };
        let length = 2 + serde_json::to_vec(&options).unwrap().len() + source.len();
        let budget = ByteBudget::new(length).unwrap();
        let frame = import_frame(&budget, source, &options).unwrap();
        assert_eq!(budget.used(), length);
        assert!(matches!(
            import_frame(&budget, source, &options),
            Err(MediaError::Api(ApiError::Capacity))
        ));
        let (decoded, received) = parse_import(&frame.into_bytes()).unwrap();
        assert_eq!(received, options);
        assert_eq!(decoded.as_ref(), source);
        assert_eq!(budget.used(), length);
        drop(decoded);
        assert_eq!(budget.used(), 0);
    }

    #[test]
    fn unsupported_capability_is_distinct_from_invalid_input_and_redacts_backend_text() {
        let failure =
            map_failure(MediaError::Unsupported("private backend detail".into())).unwrap();
        let encoded = serde_json::to_value(failure).unwrap();
        assert_eq!(encoded, serde_json::json!({"code": "unsupported"}));
        let decoded: Failure = serde_json::from_value(encoded).unwrap();
        assert!(matches!(decoded.into_error(), MediaError::Unsupported(_)));
        let invalid = map_failure(MediaError::InvalidInput("bad request".into())).unwrap();
        assert_eq!(
            serde_json::to_value(invalid).unwrap(),
            serde_json::json!({"code": "invalid"})
        );
    }
}
