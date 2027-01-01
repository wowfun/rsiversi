use crate::{Result, SessionError};
use rsi_agent_turn_protocol::{
    JobPreview, JobPreviewStream, MAXIMUM_TURN_JOBS_BYTES, TurnJobsPage,
};
use rsi_api_protocol::{ByteBudget, ByteReservation};
use std::{ops::Range, sync::Arc};

/// Separate finite Jobs capture and decoded-payload retention pool.
#[derive(Clone, Debug, Default)]
pub struct JobsRetention(ByteBudget);

/// Admission acquired before Jobs sampling or wire materialization.
#[derive(Debug)]
pub struct JobsCollection(ByteReservation);

#[derive(Debug)]
struct Retained {
    page: TurnJobsPage,
    _reservation: ByteReservation,
}

/// One immutable status page whose final clone owns its retained bytes.
#[derive(Clone, Debug)]
pub struct JobsSnapshot(Arc<Retained>);
impl JobsSnapshot {
    /// Borrows the complete validated page without dropping retention.
    pub fn page(&self) -> &TurnJobsPage {
        &self.0.page
    }
}
impl serde::Serialize for JobsSnapshot {
    fn serialize<S: serde::Serializer>(
        &self,
        serializer: S,
    ) -> std::result::Result<S::Ok, S::Error> {
        self.0.page.serialize(serializer)
    }
}
impl JobsRetention {
    /// Current canonical payload and admitted capture bytes.
    pub fn retained_bytes(&self) -> usize {
        self.0.used()
    }
    /// Admits a bounded 256-row native list including worst-case escaped diagnostics.
    pub fn reserve_capture(&self) -> Result<JobsCollection> {
        self.0
            .reserve(8 * 1024 * 1024)
            .map(JobsCollection)
            .map_err(|_| SessionError::Capacity)
    }
    /// Admits one complete wire page before decode.
    pub fn reserve_decode(&self) -> Result<JobsCollection> {
        self.0
            .reserve(MAXIMUM_TURN_JOBS_BYTES)
            .map(JobsCollection)
            .map_err(|_| SessionError::Capacity)
    }
}
impl JobsCollection {
    /// Validates a page and retains its exact bytes, releasing unused admission.
    pub fn retain(mut self, page: TurnJobsPage) -> Result<JobsSnapshot> {
        page.validate()
            .map_err(|error| SessionError::Invalid(error.to_string()))?;
        let bytes = page
            .encoded_len()
            .map_err(|error| SessionError::Invalid(error.to_string()))?;
        self.0
            .shrink(bytes)
            .map_err(|error| SessionError::Invalid(error.to_string()))?;
        Ok(JobsSnapshot(Arc::new(Retained {
            page,
            _reservation: self.0,
        })))
    }
}

/// Coalesced, process-local job rosters for one authorized Session.
pub type BackgroundJobsStream =
    futures_util::stream::BoxStream<'static, Result<Vec<rsi_jobs::JobRosterRow>>>;

/// An already running command selected under a single Session.
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum JobOutputTarget {
    /// An expanded command in the active Turn.
    Foreground {
        /// Current Turn.
        turn_id: rsi_agent_session_protocol::TurnId,
        /// Originating durable Tool effect.
        effect_id: rsi_agent_session_protocol::EffectId,
    },
    /// A published Session roster row.
    Background(BackgroundJobId),
}

/// Maximum raw bytes per stream in an output observation.
pub const JOB_OUTPUT_TAIL_BYTES: usize = 8192;

/// An initial snapshot and then only the bytes added to each visible tail.
pub type JobOutputStream = futures_util::stream::BoxStream<'static, Result<JobOutputUpdate>>;

/// Keep the specified suffix of each previous stream and append the new bytes.
/// A keep count of zero replaces the corresponding stream.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct JobOutputUpdate {
    /// Bytes retained from the previous stdout tail.
    pub stdout_keep: usize,
    /// Bytes retained from the previous stderr tail.
    pub stderr_keep: usize,
    /// Latest status, newly visible absolute ranges and completed-output references.
    pub append: JobPreview,
}

/// Byte ranges for a single output observation. Holds no output or process handle.
#[derive(Debug, Default)]
pub struct JobOutputCursor {
    stdout: Range<u64>,
    stderr: Range<u64>,
    status: Option<rsi_jobs::JobStatus>,
}

impl JobOutputCursor {
    /// Converts an admitted sample into a change, consuming its raw buffers.
    pub fn advance(&mut self, mut sample: JobPreview) -> Option<JobOutputUpdate> {
        let stdout = sample.stdout.start..sample.stdout.end;
        let stderr = sample.stderr.start..sample.stderr.end;
        if self.stdout == stdout && self.stderr == stderr && self.status == Some(sample.status) {
            return None;
        }
        let stdout_keep = trim_overlap(&self.stdout, &mut sample.stdout);
        let stderr_keep = trim_overlap(&self.stderr, &mut sample.stderr);
        self.stdout = stdout;
        self.stderr = stderr;
        self.status = Some(sample.status);
        Some(JobOutputUpdate {
            stdout_keep,
            stderr_keep,
            append: sample,
        })
    }

    /// Admits an external update against this receiver's previous byte ranges.
    pub fn accept(&mut self, update: &JobOutputUpdate) -> Result<()> {
        let stdout = continued(&self.stdout, update.stdout_keep, &update.append.stdout)?;
        let stderr = continued(&self.stderr, update.stderr_keep, &update.append.stderr)?;
        self.stdout = stdout;
        self.stderr = stderr;
        self.status = Some(update.append.status);
        Ok(())
    }
}

fn trim_overlap(previous: &Range<u64>, tail: &mut JobPreviewStream) -> usize {
    if previous.start > tail.start || previous.end <= tail.start || previous.end > tail.end {
        return 0;
    }
    // Both ranges belong to this observation's immutable, append-only job.
    let keep = usize::try_from(previous.end - tail.start).expect("overlap fits the admitted tail");
    tail.bytes.drain(..keep);
    tail.start = previous.end;
    tail.truncated = true;
    keep
}

fn continued(previous: &Range<u64>, keep: usize, tail: &JobPreviewStream) -> Result<Range<u64>> {
    if keep > 0 && (tail.start != previous.end || keep as u64 > previous.end - previous.start) {
        return Err(SessionError::Invalid(
            "job output does not continue the preceding sample".into(),
        ));
    }
    tail.validate(JOB_OUTPUT_TAIL_BYTES)
        .map_err(|err| SessionError::Invalid(err.to_string()))?;
    if keep > JOB_OUTPUT_TAIL_BYTES - tail.bytes.len() {
        return Err(SessionError::Invalid(
            "job output exceeds its retained window".into(),
        ));
    }
    Ok(tail.start - keep as u64..tail.end)
}

/// An observed job and the exact Tool invocation that started it.
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BackgroundJobId {
    /// Process-local job identity.
    pub id: String,
    /// Durable originating Tool effect.
    pub origin: rsi_agent_session_protocol::EffectId,
}

#[cfg(test)]
mod tests {
    use super::*;
    use rsi_jobs::JobStatus;

    fn tail(start: u64, bytes: &[u8]) -> JobPreviewStream {
        JobPreviewStream {
            bytes: bytes.to_vec(),
            start,
            end: start + bytes.len() as u64,
            truncated: start != 0,
            full_output: None,
        }
    }

    #[test]
    fn observation_forwards_each_suffix_and_resets_on_a_gap() {
        let mut sender = JobOutputCursor::default();
        let mut receiver = JobOutputCursor::default();
        let mut sample = JobPreview {
            status: JobStatus::Running,
            stdout: tail(0, b"abc"),
            stderr: tail(0, b"oops"),
        };
        let first = sender.advance(sample.clone()).unwrap();
        assert_eq!((first.stdout_keep, first.stderr_keep), (0, 0));
        assert_eq!(first.append, sample);
        receiver.accept(&first).unwrap();
        assert!(sender.advance(sample.clone()).is_none());
        sample.stdout = tail(1, b"bcd");
        let delta = sender.advance(sample.clone()).unwrap();
        assert_eq!((delta.stdout_keep, delta.stderr_keep), (2, 4));
        assert_eq!(delta.append.stdout, tail(3, b"d"));
        assert_eq!(delta.append.stderr, tail(4, b""));
        receiver.accept(&delta).unwrap();
        assert!(receiver.accept(&delta).is_err());

        sample.stdout = tail(10240, b"reset");
        let reset = sender.advance(sample.clone()).unwrap();
        assert_eq!(reset.stdout_keep, 0);
        assert_eq!(reset.append.stdout, sample.stdout);
        receiver.accept(&reset).unwrap();
        sample.status = JobStatus::Completed;
        let last = sender.advance(sample).unwrap();
        assert_eq!(last.append.status, JobStatus::Completed);
        assert!(last.append.stdout.bytes.is_empty());
        assert!(last.append.stderr.bytes.is_empty());
        receiver.accept(&last).unwrap();
        assert!(JobOutputCursor::default().accept(&last).is_err());
    }

    #[test]
    fn an_update_cannot_expand_the_view_beyond_the_job_tail_limit() {
        let data = vec![b'x'; JOB_OUTPUT_TAIL_BYTES];
        let mut cursor = JobOutputCursor::default();
        let mut update = JobOutputUpdate {
            stdout_keep: 0,
            stderr_keep: 0,
            append: JobPreview {
                status: JobStatus::Running,
                stdout: tail(0, &data),
                stderr: tail(0, b""),
            },
        };
        cursor.accept(&update).unwrap();
        update.stdout_keep = data.len();
        update.append.stdout = tail(data.len() as u64, b"y");
        assert!(cursor.accept(&update).is_err());
        update.stdout_keep -= 1;
        cursor.accept(&update).unwrap();
    }
}
