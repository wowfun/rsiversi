//! Finite raw process preview, independent of terminal decoding.
use crate::{Result, TurnError};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use rsi_agent_session_protocol::{EffectId, SessionId, TurnId};
use serde::{Deserialize, Serialize};

/// Maximum encoded reply including all identities.
pub const MAXIMUM_JOB_PREVIEW_BYTES: usize = 60 * 1024;
const MAXIMUM_STREAM_BYTES: usize = 32 * 1024;

/// One exact current-claim preview request.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct JobPreviewRequest {
    /// Current active Turn.
    pub turn_id: TurnId,
    /// Exact claim generation from Jobs status.
    pub generation: u64,
    /// Process-local job identity.
    pub job_id: String,
    /// Originating durable Tool effect, not model call ID.
    pub effect_id: EffectId,
    /// Newest stdout bytes requested, within 1..=32768.
    pub stdout_bytes: usize,
    /// Newest stderr bytes requested, within 1..=32768.
    pub stderr_bytes: usize,
}
impl JobPreviewRequest {
    /// Checks finite bounds before any lookup or allocation.
    pub fn validate(&self) -> Result<()> {
        rsi_jobs::validate_job_identifier("job identity", &self.job_id).map_err(invalid)?;
        if self.generation == 0
            || [self.stdout_bytes, self.stderr_bytes]
                .iter()
                .any(|n| !(1..=MAXIMUM_STREAM_BYTES).contains(n))
            || self.stdout_bytes + self.stderr_bytes > 40 * 1024
        {
            return Err(invalid("invalid job preview bounds"));
        }
        Ok(())
    }
}

/// Exact newest raw bytes. The JSON representation uses padded base64.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct JobPreviewStream {
    /// Producer bytes, unchanged for local observers.
    #[serde(
        rename = "base64",
        serialize_with = "encode",
        deserialize_with = "decode"
    )]
    pub bytes: Vec<u8>,
    /// Whole-stream offset of the first returned byte.
    pub start: u64,
    /// Whole-stream offset after the last returned byte.
    pub end: u64,
    /// Whether the preview omits an earlier prefix.
    pub truncated: bool,
    /// Optional best-effort completed-output reference.
    pub full_output: Option<rsi_spill::SpillLocator>,
}

fn encode<S: serde::Serializer>(
    bytes: &[u8],
    serializer: S,
) -> std::result::Result<S::Ok, S::Error> {
    serializer.collect_str(&base64::display::Base64Display::new(bytes, &STANDARD))
}

fn decode<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> std::result::Result<Vec<u8>, D::Error> {
    #[derive(Deserialize)]
    struct Encoded<'a>(#[serde(borrow)] std::borrow::Cow<'a, str>);
    let Encoded(text) = Encoded::deserialize(deserializer)?;
    if text.len() > 4 * MAXIMUM_STREAM_BYTES.div_ceil(3) {
        return Err(serde::de::Error::custom(
            "job preview stream exceeds bounds",
        ));
    }
    STANDARD
        .decode(text.as_bytes())
        .map_err(serde::de::Error::custom)
}

impl JobPreviewStream {
    /// Admits a bounded producer tail without copying its bytes.
    pub fn from_read(read: rsi_jobs::JobOutputRead, maximum: usize) -> Result<Self> {
        let stream = Self {
            bytes: read.bytes,
            start: read.oldest_offset,
            end: read.next_offset,
            truncated: read.lossy,
            full_output: read.full_output.map(|reference| reference.locator),
        };
        stream.validate(maximum)?;
        Ok(stream)
    }

    /// Checks the producer or wire sample at admission.
    pub fn validate(&self, maximum: usize) -> Result<()> {
        if !(1..=MAXIMUM_STREAM_BYTES).contains(&maximum)
            || self.bytes.len() > maximum
            || self.start.checked_add(self.bytes.len() as u64) != Some(self.end)
            || self.truncated != (self.start > 0)
        {
            return Err(invalid("invalid job preview stream"));
        }
        Ok(())
    }
}

/// One sampled process state; stream samples can occur at different instants.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct JobPreview {
    /// Latest sampled status, without reporting.
    pub status: rsi_jobs::JobStatus,
    /// Newest raw stdout.
    pub stdout: JobPreviewStream,
    /// Newest raw stderr.
    pub stderr: JobPreviewStream,
}

/// Reply bound to the exact request and immutable Session handle.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct JobPreviewPage {
    /// Exact Session owner.
    pub session_id: SessionId,
    /// Echoed request including claim generation and effect.
    pub request: JobPreviewRequest,
    /// `None` means live output is gone or the producer declines preview.
    pub preview: Option<JobPreview>,
}
impl JobPreviewPage {
    /// Validates untrusted responses before presentation or retention.
    pub fn validate_for(&self, session: &SessionId, request: &JobPreviewRequest) -> Result<()> {
        request.validate()?;
        if &self.session_id != session || &self.request != request {
            return Err(invalid("job preview binding differs"));
        }
        if let Some(preview) = &self.preview {
            preview.stdout.validate(request.stdout_bytes)?;
            preview.stderr.validate(request.stderr_bytes)?;
        }
        Ok(())
    }
}
fn invalid(error: impl std::fmt::Display) -> TurnError {
    TurnError::Invalid(error.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn raw_preview_admission_checks_coordinates_before_encoding_and_decode_is_canonical() {
        let read = || rsi_jobs::JobOutputRead {
            bytes: b"f".to_vec(),
            oldest_offset: 0,
            next_offset: 1,
            lossy: false,
            full_output: None,
        };
        let sample = read();
        let original = sample.bytes.as_ptr();
        let stream = JobPreviewStream::from_read(sample, 1).unwrap();
        assert_eq!(stream.bytes.as_ptr(), original);
        assert_eq!(stream.bytes, b"f");
        assert_eq!(serde_json::to_value(&stream).unwrap()["base64"], "Zg==");
        let reference = rsi_spill::SpillLocator::new(
            &rsi_spill::SpillScope::new("session", "preview"),
            [7; 16],
        );
        let mut retained = read();
        retained.full_output = Some(rsi_spill::SpillRef {
            locator: reference.clone(),
            bytes: 1,
        });
        let retained = JobPreviewStream::from_read(retained, 1).unwrap();
        assert_eq!(retained.full_output.as_ref(), Some(&reference));
        let mut wire = serde_json::to_value(&retained).unwrap();
        assert_eq!(wire["full_output"], reference.as_str());
        assert_eq!(
            serde_json::from_value::<JobPreviewStream>(wire.clone()).unwrap(),
            retained
        );
        wire["full_output"] = serde_json::json!("arbitrary-former-id");
        assert!(serde_json::from_value::<JobPreviewStream>(wire).is_err());
        for base64 in ["Zh==", "Zg", "Zg=", "Zg===", "Zg==\n"] {
            let mut invalid = serde_json::to_value(&stream).unwrap();
            invalid["base64"] = serde_json::json!(base64);
            assert!(
                serde_json::from_value::<JobPreviewStream>(invalid).is_err(),
                "{base64:?} must not be accepted as canonical base64"
            );
        }
        for case in 0..3 {
            let mut invalid = read();
            match case {
                0 => invalid.next_offset = 2,
                1 => invalid.lossy = true,
                _ => invalid.bytes.push(0),
            }
            assert!(JobPreviewStream::from_read(invalid, 1).is_err());
        }
        assert!(JobPreviewStream::from_read(read(), 0).is_err());
    }

    #[test]
    fn maximum_binary_page_fits_the_wire_bound_and_rejects_rebinding_or_expansion() {
        use rsi_agent_session_protocol::MAXIMUM_AGENT_IDENTIFIER_BYTES;
        let id = "a".repeat(MAXIMUM_AGENT_IDENTIFIER_BYTES);
        let request = JobPreviewRequest {
            turn_id: TurnId::new(&id).unwrap(),
            generation: u64::MAX,
            job_id: "j".repeat(rsi_jobs::MAXIMUM_JOB_IDENTIFIER_BYTES),
            effect_id: EffectId::new(&id).unwrap(),
            stdout_bytes: 32 * 1024,
            stderr_bytes: 8 * 1024,
        };
        let stream = |bytes: usize| {
            JobPreviewStream::from_read(
                rsi_jobs::JobOutputRead {
                    bytes: vec![255; bytes],
                    oldest_offset: u64::MAX - bytes as u64,
                    next_offset: u64::MAX,
                    lossy: true,
                    full_output: Some(rsi_spill::SpillRef {
                        locator: rsi_spill::SpillLocator::new(
                            &rsi_spill::SpillScope::new("test", "preview"),
                            [0xaa; 16],
                        ),
                        bytes: bytes as u64 + 1,
                    }),
                },
                32 * 1024,
            )
            .unwrap()
        };
        let page = JobPreviewPage {
            session_id: SessionId::new(&id).unwrap(),
            request: request.clone(),
            preview: Some(JobPreview {
                status: rsi_jobs::JobStatus::Running,
                stdout: stream(request.stdout_bytes),
                stderr: stream(request.stderr_bytes),
            }),
        };
        page.validate_for(&page.session_id, &request).unwrap();
        let wire = serde_json::to_vec(&page).unwrap();
        assert!(wire.len() <= MAXIMUM_JOB_PREVIEW_BYTES);
        assert_eq!(
            serde_json::from_slice::<JobPreviewPage>(&wire).unwrap(),
            page
        );
        let mut rebound = request.clone();
        rebound.generation = 2;
        assert!(page.validate_for(&page.session_id, &rebound).is_err());
        let mut excessive = request.clone();
        excessive.stderr_bytes = 32 * 1024;
        assert!(excessive.validate().is_err());
        let mut invalid = stream(3);
        invalid.start += 1;
        assert!(invalid.validate(3).is_err());
        assert!(stream(4).validate(3).is_err());
        assert!(stream(3).validate(usize::MAX).is_err());
        let mut invalid = page.clone();
        invalid.preview.as_mut().unwrap().stderr = stream(request.stderr_bytes + 1);
        assert!(invalid.validate_for(&page.session_id, &request).is_err());
        let mut wire = serde_json::to_value(stream(1)).unwrap();
        wire["base64"] = serde_json::json!("AAAA".repeat(MAXIMUM_STREAM_BYTES.div_ceil(3) + 1));
        assert!(serde_json::from_value::<JobPreviewStream>(wire).is_err());
    }
}
