//! Ongoing byte-protocol seam, independent of batch stdin and lossy tail readers.
use super::{
    Arc, LocalContract, NativeLaunch, ProcessOutcome, ProcessOutput, ProcessSpec, Result,
    async_trait, fmt, validate_capture, validate_environment, validate_pipe_plan,
};
/// Maximum one duplex read or write chunk.
pub const MAXIMUM_DUPLEX_CHUNK_BYTES: usize = 64 * 1024;
/// Fully explicit ongoing protocol process request after Sandbox confinement.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DuplexProcessSpec<P = NativeLaunch> {
    /// Exact confined executable, argv and cwd.
    pub process: P,
    /// Lossless queued stdout capacity, within the ordinary per-stream ceiling.
    pub stdout_buffer_bytes: usize,
    /// Retained stderr tail capacity.
    pub stderr_max_bytes: usize,
    /// TERM/KILL and final pipe drain grace.
    pub termination_grace_ms: u64,
}
impl<P> DuplexProcessSpec<P> {
    /// Moves the exact options into another provider's prepared-plan representation.
    pub fn try_map_process<Q>(
        self,
        map: impl FnOnce(P) -> Result<Q>,
    ) -> Result<DuplexProcessSpec<Q>> {
        Ok(DuplexProcessSpec {
            process: map(self.process)?,
            stdout_buffer_bytes: self.stdout_buffer_bytes,
            stderr_max_bytes: self.stderr_max_bytes,
            termination_grace_ms: self.termination_grace_ms,
        })
    }
}

impl DuplexProcessSpec {
    /// Validates the same process, environment and capture admission invariants.
    pub fn validate(&self) -> Result<()> {
        validate_pipe_plan(&self.process.plan)?;
        validate_environment(&self.process.environment)?;
        validate_capture(
            self.stdout_buffer_bytes,
            self.stderr_max_bytes,
            self.termination_grace_ms,
        )
    }
    /// Shares only mechanical request validation/admission with batch execution.
    pub fn into_process_spec(self) -> ProcessSpec {
        ProcessSpec {
            capture: None,
            process: self.process,
            stdin: vec![],
            stdout_max_bytes: self.stdout_buffer_bytes,
            stderr_max_bytes: self.stderr_max_bytes,
            termination_grace_ms: self.termination_grace_ms,
        }
    }
}
/// Persistent input. A partial or cancelled write never establishes replay safety.
#[async_trait]
pub trait DuplexInput: fmt::Debug + Send + Sync + 'static {
    /// Writes at most 64 KiB, returning the exact nonzero accepted prefix.
    async fn write(&self, bytes: &[u8]) -> Result<usize>;
    /// Explicitly closes stdin after prior accepted writes.
    async fn close(&self) -> Result<()>;
}
/// One ordered, consuming stdout read.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DuplexRead {
    /// Exact next bytes. Empty only at clean EOF.
    pub bytes: Vec<u8>,
    /// True when stdout reached EOF and its buffered bytes are delivered,
    /// independently of child/stderr settlement reported by `wait`.
    pub eof: bool,
}
impl DuplexRead {
    /// Consumes at most a validated positive read size from one ordered frame.
    /// The frame must contain bytes unless it is the end of the stream.
    pub fn from_frame(pending: &mut std::vec::IntoIter<u8>, maximum: usize, eof: bool) -> Self {
        if pending.len() <= maximum {
            return Self {
                bytes: std::mem::take(pending).collect(),
                eof,
            };
        }
        let bytes = pending.as_slice()[..maximum].to_vec();
        pending.nth(maximum - 1);
        Self { bytes, eof: false }
    }
}

/// One bounded lossless stdout stream; it admits only one pending reader.
#[async_trait]
pub trait DuplexOutput: fmt::Debug + Send + Sync + 'static {
    /// Consumes at most the requested 1..=64 KiB bytes without skipping output.
    async fn read(&self, maximum: usize) -> Result<DuplexRead>;
}
/// Provider-owned ongoing process control and retained byte ports.
#[async_trait]
pub trait DuplexControl: fmt::Debug + Send + Sync + 'static {
    /// Actual direct child/group-leader identity.
    fn pid(&self) -> u32;
    /// Persistent input port.
    fn stdin(&self) -> Arc<dyn DuplexInput>;
    /// Lossless ordered stdout port.
    fn stdout(&self) -> Arc<dyn DuplexOutput>;
    /// Bounded stderr tail.
    fn stderr(&self) -> Arc<dyn ProcessOutput>;
    /// Cancels pipe work and starts idempotent TERM/KILL escalation.
    fn terminate(&self);
    /// Waits for direct-child reaping and bounded pipe/group settlement.
    async fn wait(&self) -> Result<ProcessOutcome>;
    /// Waits for reaping, group disappearance and pipe-task joins, without claiming lossless EOF.
    async fn wait_settlement(&self) -> Result<()>;
}
/// Cloneable handle to one exact ongoing protocol process.
#[derive(Clone, Debug)]
pub struct ManagedDuplexProcess(Arc<DuplexOwner>);
#[derive(Debug)]
struct DuplexOwner(Arc<dyn DuplexControl>);
impl Drop for DuplexOwner {
    fn drop(&mut self) {
        self.0.terminate();
    }
}
impl ManagedDuplexProcess {
    /// Constructs a handle from the owning provider's control object.
    pub fn new(control: Arc<dyn DuplexControl>) -> Self {
        Self(Arc::new(DuplexOwner(control)))
    }
    /// Actual direct-child identity.
    pub fn pid(&self) -> u32 {
        self.0.0.pid()
    }
    /// Persistent input port.
    pub fn stdin(&self) -> Arc<dyn DuplexInput> {
        self.0.0.stdin()
    }
    /// Consuming lossless output port.
    pub fn stdout(&self) -> Arc<dyn DuplexOutput> {
        self.0.0.stdout()
    }
    /// Bounded stderr tail.
    pub fn stderr(&self) -> Arc<dyn ProcessOutput> {
        self.0.0.stderr()
    }
    /// Starts cancellation and group escalation.
    pub fn terminate(&self) {
        self.0.0.terminate();
    }
    /// Waits for resource cleanup without claiming that protocol output reached clean EOF.
    pub async fn wait_settlement(&self) -> Result<()> {
        self.0.0.wait_settlement().await
    }
    /// Waits for reaping and settlement.
    pub async fn wait(&self) -> Result<ProcessOutcome> {
        self.0.0.wait().await
    }
}
/// Sibling process provider for byte protocols, sharing batch-process admission.
#[async_trait]
pub trait DuplexProcess: fmt::Debug + Send + Sync + 'static {
    /// Validates and admits an explicitly confined ongoing process.
    async fn spawn(&self, spec: DuplexProcessSpec) -> Result<ManagedDuplexProcess>;
}
/// Local-only protocol process authority; never supplied by the output API.
#[derive(Debug)]
pub struct DuplexProcessContract;
impl LocalContract for DuplexProcessContract {
    const KEY: &'static str = "rsi.process.duplex";
    type Service = dyn DuplexProcess;
}

/// Per-stream LF splitting with a caller-supplied byte limit excluding LF.
pub struct DuplexLines {
    maximum: usize,
    partial: Vec<u8>,
    delivered: bool,
}

impl fmt::Debug for DuplexLines {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DuplexLines")
            .field("maximum", &self.maximum)
            .finish_non_exhaustive()
    }
}

impl DuplexLines {
    /// Starts between records without allocating.
    #[must_use]
    pub fn new(maximum: usize) -> Self {
        Self {
            maximum,
            partial: Vec::new(),
            delivered: false,
        }
    }

    /// Advances the input through one LF, or stores an incomplete suffix and returns `None`.
    /// A line borrows the input when possible. CR and all other bytes are payload.
    pub fn next<'line, 'input: 'line>(
        &'line mut self,
        input: &mut &'input [u8],
    ) -> Result<Option<&'line [u8]>> {
        let end = memchr::memchr(b'\n', input).unwrap_or(input.len());
        if self.delivered {
            // Reuse a large allocation only if this read already needs it for a split line.
            if self.partial.capacity() > MAXIMUM_DUPLEX_CHUNK_BYTES
                && (input.is_empty() || end < input.len())
            {
                self.partial = Vec::new();
            } else {
                self.partial.clear();
            }
            self.delivered = false;
        }
        if input.is_empty() {
            return Ok(None);
        }
        if end > self.maximum - self.partial.len() {
            return Err(super::ProcessError::Capacity);
        }
        let (part, rest) = input.split_at(end);
        let Some((_, following)) = rest.split_first() else {
            self.partial.extend_from_slice(part);
            *input = &[];
            return Ok(None);
        };
        *input = following;
        if self.partial.is_empty() {
            return Ok(Some(part));
        }
        self.partial.extend_from_slice(part);
        self.delivered = true;
        Ok(Some(&self.partial))
    }
}

#[cfg(test)]
mod tests {
    use super::{DuplexLines, MAXIMUM_DUPLEX_CHUNK_BYTES};
    use crate::ProcessError;

    #[test]
    fn only_split_lines_allocate_and_cr_is_payload() {
        let mut lines = DuplexLines::new(2);
        let mut input = b"a\r\n\nb".as_slice();
        assert_eq!(lines.next(&mut input).unwrap(), Some(&b"a\r"[..]));
        assert_eq!(lines.next(&mut input).unwrap(), Some(&b""[..]));
        assert_eq!(lines.partial.capacity(), 0);
        assert_eq!(lines.next(&mut input).unwrap(), None);
        assert!(input.is_empty());
        assert_eq!(lines.partial, b"b");
        input = b"c\nd\n";
        assert_eq!(lines.next(&mut input).unwrap(), Some(&b"bc"[..]));
        assert_eq!(input, b"d\n");
        assert_eq!(lines.next(&mut input).unwrap(), Some(&b"d"[..]));
    }

    #[test]
    fn reuse_one_chunk_and_release_large_completed_lines() {
        let mut lines = DuplexLines::new(2 * MAXIMUM_DUPLEX_CHUNK_BYTES);
        let chunk = vec![42; MAXIMUM_DUPLEX_CHUNK_BYTES];
        assert_eq!(lines.next(&mut &chunk[..]).unwrap(), None);
        let allocation = lines.partial.as_ptr();
        for _ in 0..2 {
            assert_eq!(lines.next(&mut &b"\n"[..]).unwrap(), Some(&chunk[..]));
            assert_eq!(lines.next(&mut &chunk[..]).unwrap(), None);
            assert_eq!(lines.partial.as_ptr(), allocation);
        }
        assert_eq!(lines.next(&mut &chunk[..]).unwrap(), None);
        let mut end = &b"\n"[..];
        assert_eq!(
            lines.next(&mut end).unwrap().unwrap().len(),
            chunk.len() * 2
        );
        assert_eq!(lines.next(&mut end).unwrap(), None);
        assert_eq!(lines.partial.capacity(), 0);
    }

    #[test]
    fn successive_split_lines_share_scratch_only_while_needed() {
        let mut lines = DuplexLines::new(2 * MAXIMUM_DUPLEX_CHUNK_BYTES);
        let chunk = vec![42; MAXIMUM_DUPLEX_CHUNK_BYTES];
        assert_eq!(lines.next(&mut &chunk[..]).unwrap(), None);
        let mut input = &b"a\nb"[..];
        assert_eq!(
            lines.next(&mut input).unwrap().unwrap().len(),
            chunk.len() + 1
        );
        let allocation = lines.partial.as_ptr();
        assert_eq!(lines.next(&mut input).unwrap(), None);
        assert_eq!(lines.partial.as_ptr(), allocation);
        input = b"c\nok\n";
        assert_eq!(lines.next(&mut input).unwrap(), Some(&b"bc"[..]));
        assert_eq!(lines.next(&mut input).unwrap(), Some(&b"ok"[..]));
        assert_eq!(lines.partial.capacity(), 0);
    }

    #[test]
    fn overflow_is_rejected_before_copy_or_consumption_at_every_split() {
        for split in 0..=4 {
            let mut lines = DuplexLines::new(4);
            let mut head = &b"abcd"[..split];
            assert_eq!(lines.next(&mut head).unwrap(), None);
            for data in [&b"abcde\n"[split..], &b"abcde"[split..]] {
                let mut rest = data;
                assert_eq!(lines.next(&mut rest), Err(ProcessError::Capacity));
                assert_eq!(rest, data);
                assert_eq!(lines.partial, &b"abcd"[..split]);
            }
            let mut suffix = &b"abcd\n"[split..];
            assert_eq!(lines.next(&mut suffix).unwrap(), Some(&b"abcd"[..]));
        }
    }
}
