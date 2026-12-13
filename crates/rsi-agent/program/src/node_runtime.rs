//! Shared Node binary verification, strict environment allowlist, and `rsi.node.runtime` contract.
use crate::ProgramConfiguration;
use async_trait::async_trait;
use rsi_meta::{
    ActivationPlan, ConfigValue, LocalContract, MetaError, PluginFactory, PreparedActivation,
};
use serde::Deserialize;
use std::path::Path;
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;
use tokio::io::AsyncReadExt as _;

/// Plugin and contract identity for the shared Node runtime owner.
pub const NODE_RUNTIME_PLUGIN_ID: &str = "rsi.node.runtime";
/// Minimum supported Node.js version (`>= 22.18.0`).
pub const MINIMUM_NODE_VERSION: (u32, u32, u32) = (22, 18, 0);
const NODE_PROBE_TIMEOUT: Duration = Duration::from_secs(5);
const NODE_PROBE_SCRIPT: &str =
    "process.stdout.write(JSON.stringify({version:process.versions.node,arch:process.arch}))";

const UNIX_ALLOWED_ENVIRONMENT: &[&str] = &[
    "HOME",
    "TMPDIR",
    "PATH",
    "LANG",
    "LC_ALL",
    "SSL_CERT_FILE",
    "SSL_CERT_DIR",
];

const WINDOWS_ALLOWED_ENVIRONMENT: &[&str] = &[
    "SystemRoot",
    "WINDIR",
    "COMSPEC",
    "PATHEXT",
    "TEMP",
    "TMP",
    "USERPROFILE",
    "LOCALAPPDATA",
    "APPDATA",
];

pub(crate) fn has_batch_extension(path: &Path) -> bool {
    path.extension()
        .and_then(std::ffi::OsStr::to_str)
        .is_some_and(|ext| ext.eq_ignore_ascii_case("cmd") || ext.eq_ignore_ascii_case("bat"))
}

pub(super) fn validate_node_environment_for_platform(
    environment: &[(String, String)],
    windows: bool,
) -> Result<(), String> {
    let allowed = if windows {
        WINDOWS_ALLOWED_ENVIRONMENT
    } else {
        UNIX_ALLOWED_ENVIRONMENT
    };
    for (index, (name, value)) in environment.iter().enumerate() {
        let matches = |key: &str| {
            if windows {
                key.eq_ignore_ascii_case(name)
            } else {
                key == name
            }
        };
        if !allowed.iter().any(|key| matches(key)) || value.contains('\0') {
            return Err("invalid or unsupported program environment variable".into());
        }
        if environment[..index].iter().any(|(key, _)| matches(key)) {
            return Err("duplicate program environment variable".into());
        }
    }
    Ok(())
}

fn parse_node_version(raw: &str) -> Result<(u32, u32, u32), String> {
    let trimmed = raw.strip_prefix('v').unwrap_or(raw);
    let core = trimmed
        .split_once(['-', '+'])
        .map_or(trimmed, |(version, _)| version);
    let mut parts = core.split('.');
    let mut next = |name: &str| {
        parts
            .next()
            .and_then(|part| part.parse::<u32>().ok())
            .ok_or_else(|| format!("invalid Node {name} version `{raw}`"))
    };
    let version = (next("major")?, next("minor")?, next("patch")?);
    if parts.next().is_some() {
        return Err(format!("invalid Node version `{raw}`"));
    }
    Ok(version)
}

/// Expected `process.arch` reported by Node for the compiled host architecture.
pub const fn expected_node_arch() -> &'static str {
    if cfg!(target_arch = "x86_64") {
        "x64"
    } else if cfg!(target_arch = "aarch64") {
        "arm64"
    } else if cfg!(target_arch = "x86") {
        "ia32"
    } else if cfg!(target_arch = "riscv64") {
        "riscv64"
    } else {
        std::env::consts::ARCH
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct NodeProbeOutput {
    version: String,
    arch: String,
}

/// Process-local supply published only after the native Node probe succeeds.
#[derive(Debug)]
pub struct NodeRuntime {
    pub(super) configuration: Arc<ProgramConfiguration>,
}

impl NodeRuntime {
    async fn activate(mut configuration: ProgramConfiguration) -> Result<Self, String> {
        let canonical = tokio::fs::canonicalize(&configuration.node)
            .await
            .map_err(|error| format!("Node executable is unavailable: {error}"))?;
        if has_batch_extension(&canonical) {
            return Err("Node executable must be a native binary, not a batch script".into());
        }
        let metadata = tokio::fs::metadata(&canonical)
            .await
            .map_err(|error| format!("Node executable is unavailable: {error}"))?;
        if !metadata.is_file() {
            return Err("Node executable is not a regular file".into());
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            if metadata.permissions().mode() & 0o111 == 0 {
                return Err("Node executable lacks execute permission".into());
            }
        }
        let mut command = tokio::process::Command::new(&canonical);
        command
            .env_clear()
            .envs(
                configuration
                    .environment
                    .iter()
                    .map(|(k, v)| (k.as_str(), v.as_str())),
            )
            .arg("--no-warnings")
            .arg("--eval")
            .arg(NODE_PROBE_SCRIPT)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true);
        let mut child = command
            .spawn()
            .map_err(|error| format!("failed to launch Node executable for probe: {error}"))?;
        let probe = tokio::time::timeout(NODE_PROBE_TIMEOUT, async {
            let mut bytes = Vec::new();
            child
                .stdout
                .take()
                .expect("piped probe stdout")
                .take(crate::runtime::MAXIMUM_FRAME as u64 + 1)
                .read_to_end(&mut bytes)
                .await
                .map_err(|e| e.to_string())?;
            if bytes.len() > crate::runtime::MAXIMUM_FRAME {
                return Err("Node probe output exceeds 1 MiB".to_owned());
            }
            let status = child.wait().await.map_err(|e| e.to_string())?;
            if !status.success() {
                return Err(format!("Node executable probe exited with status {status}"));
            }
            serde_json::from_slice::<NodeProbeOutput>(&bytes)
                .map_err(|e| format!("invalid Node probe result: {e}"))
        })
        .await
        .map_err(|_| "Node executable probe timed out after 5s".to_owned())??;
        let parsed = parse_node_version(&probe.version)?;
        if parsed < MINIMUM_NODE_VERSION {
            return Err(format!(
                "Node >= {}.{}.{} is required, found {}",
                MINIMUM_NODE_VERSION.0,
                MINIMUM_NODE_VERSION.1,
                MINIMUM_NODE_VERSION.2,
                probe.version
            ));
        }
        let expected_arch = expected_node_arch();
        if probe.arch != expected_arch {
            return Err(format!(
                "Node architecture mismatch: expected `{expected_arch}`, found `{}`",
                probe.arch
            ));
        }
        configuration.node = canonical;
        Ok(Self {
            configuration: Arc::new(configuration),
        })
    }

    /// Canonical path to the verified `node` binary.
    pub fn executable(&self) -> &Path {
        &self.configuration.node
    }

    /// Explicit allowlisted child environment pairs.
    pub fn environment(&self) -> &[(String, String)] {
        &self.configuration.environment
    }
}

/// Process-local contract supplying the verified shared [`NodeRuntime`].
#[derive(Debug)]
pub struct NodeRuntimeContract;

impl LocalContract for NodeRuntimeContract {
    const KEY: &'static str = NODE_RUNTIME_PLUGIN_ID;
    type Service = NodeRuntime;
}

/// Factory for `rsi.node.runtime` (`UpdateMode::RestartRequired`).
#[derive(Clone, Copy, Debug, Default)]
pub struct NodeRuntimeFactory;

#[async_trait]
impl PluginFactory for NodeRuntimeFactory {
    fn prepare(&self, desired: &ConfigValue) -> rsi_meta::Result<PreparedActivation> {
        let configuration = ProgramConfiguration::deserialize(desired)
            .map_err(|error| MetaError::InvalidInput(error.to_string()))?;
        configuration.validate().map_err(MetaError::InvalidInput)?;
        let retained = size_of_val(&configuration) + configuration.heap_bytes();
        Ok(PreparedActivation::with_state(
            desired.clone(),
            configuration,
            retained,
        ))
    }

    async fn activate(&self, mut plan: ActivationPlan) -> rsi_meta::Result<()> {
        let configuration = plan.take_state::<ProgramConfiguration>()?;
        let runtime = Arc::new(
            NodeRuntime::activate(configuration)
                .await
                .map_err(MetaError::Activation)?,
        );
        let supply = plan
            .context()
            .provide_local::<NodeRuntimeContract>(runtime)?;
        plan.defer(
            "withdraw shared node runtime",
            Box::new(move || {
                Box::pin(async move {
                    drop(supply);
                    Ok(())
                })
            }),
        )
    }
}

/// Configuration accepted by `rsi.agent.program.runtime` (either direct or shared `rsi.node.runtime`).
#[derive(Clone, Debug, Deserialize)]
#[serde(untagged)]
pub enum ProgramRuntimeSource {
    /// Explicit standalone `ProgramConfiguration`.
    Direct(ProgramConfiguration),
    /// Consumes the active shared `NodeRuntimeContract` (`{"shared_node_runtime": true}`).
    Shared {
        /// Must be `true` to opt into `NodeRuntimeContract`.
        shared_node_runtime: bool,
    },
}

impl ProgramRuntimeSource {
    /// Validates static configuration without probing Node.
    ///
    /// # Errors
    /// Rejects invalid direct configuration or `shared_node_runtime: false`.
    pub fn validate(&self) -> Result<(), String> {
        match self {
            Self::Direct(configuration) => configuration.validate(),
            Self::Shared {
                shared_node_runtime: true,
            } => Ok(()),
            Self::Shared {
                shared_node_runtime: false,
            } => Err("shared_node_runtime must be true when specified".into()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    #[cfg(unix)]
    #[tokio::test]
    async fn probe_rejects_oversized_output_before_status_or_decoding() {
        use std::os::unix::fs::PermissionsExt as _;
        let root = tempfile::tempdir().unwrap();
        let node = root.path().join("probe");
        std::fs::write(
            &node,
            "#!/bin/sh\nprintf '%1048577s' ''\nexit 17\n",
        )
        .unwrap();
        std::fs::set_permissions(&node, std::fs::Permissions::from_mode(0o700)).unwrap();
        let config = ProgramConfiguration {
            node,
            environment: vec![],
        };
        config.validate().unwrap();
        let error = NodeRuntime::activate(config).await.unwrap_err();
        assert_eq!(error, "Node probe output exceeds 1 MiB");
    }

    #[tokio::test]
    #[ignore = "requires explicit RSI_TEST_NODE native integration"]
    async fn shared_probe_publishes_only_the_canonical_path_and_child_environment() {
        let node = PathBuf::from(std::env::var_os("RSI_TEST_NODE").unwrap());
        let expected = node.canonicalize().unwrap();
        #[cfg(windows)]
        let environment = vec![("SystemRoot".into(), std::env::var("SystemRoot").unwrap())];
        #[cfg(not(windows))]
        let environment = vec![("LANG".into(), "C".into())];
        let config = ProgramConfiguration {
            node,
            environment: environment.clone(),
        };
        config.validate().unwrap();
        let runtime = NodeRuntime::activate(config).await.unwrap();
        assert_eq!(runtime.executable(), expected);
        assert_eq!(runtime.environment(), environment);
    }

    #[test]
    fn allowlists_and_rejects_injecting_or_unknown_environment_variables() {
        let unix_ok = vec![
            ("HOME".into(), "/home/test".into()),
            ("PATH".into(), "/usr/bin".into()),
            ("SSL_CERT_FILE".into(), "/etc/ssl/cert.pem".into()),
        ];
        assert!(validate_node_environment_for_platform(&unix_ok, false).is_ok());

        let win_ok = vec![
            ("systemroot".into(), r"C:\Windows".into()),
            ("PATHEXT".into(), ".COM;.EXE".into()),
            ("APPDATA".into(), r"C:\Users\test\AppData\Roaming".into()),
        ];
        assert!(validate_node_environment_for_platform(&win_ok, true).is_ok());

        for bad in [
            vec![("NODE_OPTIONS".into(), "--require x".into())],
            vec![("LD_PRELOAD".into(), "/tmp/evil.so".into())],
            vec![("DYLD_INSERT_LIBRARIES".into(), "/tmp/evil.dylib".into())],
            vec![("SECRET_KEY".into(), "123".into())],
            vec![("HOME".into(), "bad\0path".into())],
            vec![("tmp".into(), "bad\0path".into())],
            vec![("=PATH".into(), "x".into())],
            vec![(String::new(), "x".into())],
            vec![("PATH".into(), "a".into()), ("PATH".into(), "b".into())],
        ] {
            assert!(validate_node_environment_for_platform(&bad, false).is_err());
            assert!(validate_node_environment_for_platform(&bad, true).is_err());
        }
        assert!(
            validate_node_environment_for_platform(
                &[
                    ("SystemRoot".into(), "a".into()),
                    ("SYSTEMROOT".into(), "b".into())
                ],
                true,
            )
            .is_err()
        );
    }

    #[test]
    fn rejects_batch_scripts_and_parses_semver_bounds() {
        let abs_cmd = if cfg!(windows) {
            PathBuf::from(r"C:\nodejs\node.cmd")
        } else {
            PathBuf::from("/usr/local/bin/node.cmd")
        };
        let cfg = ProgramConfiguration {
            node: abs_cmd,
            environment: vec![],
        };
        assert!(cfg.validate().is_err());
        assert_eq!(parse_node_version("22.18.0").unwrap(), (22, 18, 0));
        assert_eq!(
            parse_node_version("v26.13.1-nightly.1").unwrap(),
            (26, 13, 1)
        );
        assert!(parse_node_version("22.17.9").unwrap() < MINIMUM_NODE_VERSION);
        for invalid in ["", "v", "22", "22.18", "22.18.0.0", "22.18.bad"] {
            assert!(parse_node_version(invalid).is_err());
        }
    }
}
