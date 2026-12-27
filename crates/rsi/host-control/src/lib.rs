//! Product management and observation leases over an authenticated native stream.
#![deny(unsafe_code)]
#![warn(missing_docs)]
use rsi_api_protocol::{HostEpoch, ProtocolDescriptor};
use serde::{Deserialize, Serialize};
use std::io;
use tokio::io::{AsyncRead, AsyncReadExt as _, AsyncWrite, AsyncWriteExt as _};

/// Maximum complete JSON frame, excluding its four-byte big-endian length.
pub const MAX_FRAME: usize = 256 * 1024;
/// Generation-fenced product control request.
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Request {
    /// Active Host incarnation.
    pub epoch: HostEpoch,
    /// Required management interface.
    pub protocol: ProtocolDescriptor,
    /// Explicit management operation.
    pub command: Command,
}
/// Operations share the already running Service, without creating another Store.
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(tag = "operation", rename_all = "snake_case", deny_unknown_fields)]
pub enum Command {
    /// Read the fixture's process counters on an instrumented Host.
    #[cfg(feature = "parity-counters")]
    ParityCountersSnapshot {
        /// Exchange each reported value for zero.
        reset: bool,
    },
    /// Observe what a stop would interrupt, without retaining a lease.
    #[serde(rename = "host/active-work-summary/1")]
    ActiveWorkSummary {},
    /// Reload the current Service source through its existing Profile controller.
    Reload {},
    /// Hold automatic configuration observation until this connection closes.
    Watch {},
    /// Retain one explicitly authorized source package build.
    Build {
        /// Frozen command, filesystem authority and caller environment.
        recipe: BuildRecipe,
    },
}
/// Closed public result without exposing configs or unbounded source diagnostics.
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ReloadResult {
    /// New graph was accepted.
    Applied,
    /// Desired graph accepted with failed leaves; successful leaves remain.
    Partial,
    /// Source produced the current graph.
    Unchanged,
    /// Static code or another retained prefix requires a Host restart.
    RestartRequired,
    /// Candidate failed and the previous graph was restored.
    RolledBack,
    /// Candidate and restoration could not establish a healthy graph.
    Degraded,
}
/// One bounded management reply.
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(tag = "status", rename_all = "snake_case", deny_unknown_fields)]
pub enum Reply {
    /// An observation of one resident process without application payloads.
    #[cfg(feature = "parity-counters")]
    ParityCounters {
        /// Process that owns this counter array.
        pid: u32,
        /// Array in paired fixture order.
        counts: [u64; 8],
    },
    /// Point-in-time process work. A job can belong to a running turn.
    ActiveWorkSummary {
        /// Resident Sessions with open Turns.
        turns: usize,
        /// Active Jobs including launch and cleanup.
        jobs: usize,
    },
    /// One configuration observer is now owned by the connection.
    Watching {},
    /// Latest state of the connection's shared source build.
    Build {
        /// Coalesced build state; no command output or environment is exposed.
        update: BuildUpdate,
    },
    /// Actual reload outcome and accepted source identity.
    Reloaded {
        /// Convergence result.
        outcome: ReloadResult,
        /// Observed graph revision.
        revision: u64,
        /// Accepted source digest.
        source_revision: String,
    },
    /// A conflicting source recipe is still retaining its output; callers may retry.
    BuildBusy {},
    /// Categorical non-secret failure.
    Error {
        /// Bounded explanation.
        message: String,
    },
}

/// Explicit source authority. Debug deliberately omits command and environment values.
#[derive(Clone, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct BuildRecipe {
    /// Expected package identity.
    pub package: String,
    /// Absolute source root.
    pub directory: std::path::PathBuf,
    /// Resolved absolute native executable and literal arguments.
    pub command: Vec<String>,
    /// Confined relative package.json output.
    pub output: std::path::PathBuf,
    /// Explicit confined relative source inputs.
    pub inputs: Vec<std::path::PathBuf>,
    /// Exact scrubbed caller environment.
    pub environment: std::collections::BTreeMap<String, String>,
}
impl std::fmt::Debug for BuildRecipe {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BuildRecipe").finish_non_exhaustive()
    }
}
/// Bounded coalesced progress for a source lease.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(tag = "phase", rename_all = "snake_case", deny_unknown_fields)]
pub enum BuildUpdate {
    /// Command is running or being admitted.
    Building {},
    /// A complete package was published atomically.
    Published {
        /// Exact immutable manifest digest.
        digest: String,
        /// Linked code needs an explicit process restart.
        restart_required: bool,
    },
    /// Previous package selection remains available.
    Failed {
        /// Categorical failure, never command output.
        reason: String,
    },
}
/// Description of this interface, independent of Lifecycle v1.
pub fn protocol_descriptor() -> ProtocolDescriptor {
    rsi_api_protocol::wire_contract!()
}

/// Management extension available only to the measurement build.
#[cfg(feature = "parity-counters")]
pub fn parity_counters_descriptor() -> ProtocolDescriptor {
    ProtocolDescriptor {
        name: "rsi.host.parity-counters".into(),
        version: 1,
    }
}

impl Command {
    /// Interface required by this operation on the authenticated stream.
    pub fn protocol(&self) -> ProtocolDescriptor {
        #[cfg(feature = "parity-counters")]
        if matches!(self, Self::ParityCountersSnapshot { .. }) {
            return parity_counters_descriptor();
        }
        protocol_descriptor()
    }
}
struct Frame(Vec<u8>);

impl io::Write for Frame {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        if buf.len() > MAX_FRAME + 4 - self.0.len() {
            return Err(io::Error::other("oversized Host control frame"));
        }
        self.0.extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// Bounds encoded output before writing the length prefix.
///
/// # Errors
/// Returns an error for oversized or unserializable frames, or failed stream writes.
pub async fn encode_frame<T: Serialize>(
    stream: &mut (impl AsyncWrite + Unpin),
    value: &T,
) -> io::Result<()> {
    let encode = || {
        let mut frame = Frame(vec![0; 4]);
        serde_json::to_writer(&mut frame, value).map_err(io::Error::other)?;
        let length = u32::try_from(frame.0.len() - 4).expect("frame length bounded by MAX_FRAME");
        frame.0[..4].copy_from_slice(&length.to_be_bytes());
        Ok::<_, io::Error>(frame.0)
    };
    #[cfg(feature = "parity-counters")]
    let bytes = rsi_counters::suppressed(encode)?;
    #[cfg(not(feature = "parity-counters"))]
    let bytes = encode()?;
    stream.write_all(&bytes).await?;
    stream.flush().await
}
/// Bounds allocation before parsing strict operation DTOs.
///
/// # Errors
/// Returns an error for invalid lengths or payloads, or failed stream reads.
pub async fn decode_frame<T: serde::de::DeserializeOwned>(
    stream: &mut (impl AsyncRead + Unpin),
) -> io::Result<T> {
    let length = stream.read_u32().await? as usize;
    if length == 0 || length > MAX_FRAME {
        return Err(io::Error::other("invalid Host control length"));
    }
    let mut bytes = vec![0; length];
    stream.read_exact(&mut bytes).await?;
    serde_json::from_slice(&bytes).map_err(|_| io::Error::other("invalid Host control frame"))
}
#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn counter_frames_preserve_bytes_and_exclude_the_whole_write() {
        let mut bytes = Vec::new();
        for value in ["界\n\"".to_owned(), "a".repeat(MAX_FRAME - 2)] {
            bytes.clear();
            encode_frame(&mut bytes, &value).await.unwrap();
            let json = serde_json::to_vec(&value).unwrap();
            assert_eq!(bytes[..4], u32::try_from(json.len()).unwrap().to_be_bytes());
            assert_eq!(bytes[4..], json);
            assert_eq!(
                decode_frame::<String>(&mut &bytes[..]).await.unwrap(),
                value
            );
        }
        bytes.clear();
        assert!(
            encode_frame(&mut bytes, &"x".repeat(MAX_FRAME - 1))
                .await
                .is_err()
        );
        assert!(bytes.is_empty());
        #[cfg(feature = "parity-counters")]
        assert_eq!(rsi_counters::snapshot(false), [0; 8]);
    }
    #[test]
    fn counter_operation_and_descriptor_exist_only_on_instrumented_hosts() {
        let command = serde_json::from_str::<Command>(
            r#"{"operation":"parity_counters_snapshot","reset":true}"#,
        );
        assert_eq!(Command::Reload {}.protocol(), protocol_descriptor());
        assert_ne!(protocol_descriptor().name, "rsi.host.parity-counters");
        #[cfg(not(feature = "parity-counters"))]
        assert!(command.is_err());
        #[cfg(feature = "parity-counters")]
        {
            let command = command.unwrap();
            assert_eq!(command.protocol(), parity_counters_descriptor());
            assert!(matches!(
                command,
                Command::ParityCountersSnapshot { reset: true }
            ));
        }
    }
    #[tokio::test]
    async fn active_work_is_one_closed_observation_without_identifiers() {
        let wire = r#"{"operation":"host/active-work-summary/1"}"#;
        let command: Command = serde_json::from_str(wire).unwrap();
        assert_eq!(command.protocol(), protocol_descriptor());
        assert_eq!(serde_json::to_string(&command).unwrap(), wire);
        let mut stream = Vec::new();
        encode_frame(
            &mut stream,
            &Reply::ActiveWorkSummary { turns: 5, jobs: 11 },
        )
        .await
        .unwrap();
        assert!(matches!(
            decode_frame::<Reply>(&mut stream.as_slice()).await.unwrap(),
            Reply::ActiveWorkSummary { turns: 5, jobs: 11 }
        ));
        assert!(
            serde_json::from_str::<Command>(
                r#"{"operation":"host/active-work-summary/1","stop":true}"#
            )
            .is_err()
        );
    }

    #[tokio::test]
    async fn rejects_oversized_frames_and_unknown_operation_fields() {
        for size in [0, u32::try_from(MAX_FRAME).unwrap() + 1] {
            assert!(
                decode_frame::<Request>(&mut size.to_be_bytes().as_slice())
                    .await
                    .is_err()
            );
        }
        assert!(serde_json::from_str::<Command>(r#"{"operation":"watch","extra":true}"#).is_err());
        assert!(serde_json::from_str::<Reply>(r#"{"status":"watching","extra":true}"#).is_err());
    }
}
