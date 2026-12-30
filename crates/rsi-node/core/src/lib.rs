//! Bounded native Node.js executable verification and `rsi.node.runtime` contract.
#![deny(unsafe_code)]
#![warn(missing_docs)]

mod discovery;
pub use discovery::{DiscoveredNode, StartupPath};

use async_trait::async_trait;
use rsi_meta::{
    ActivationPlan, ConfigValue, LocalContract, MetaError, PluginFactory, PreparedActivation,
};
use serde::Deserialize;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;
use tokio::io::AsyncReadExt as _;

/// Plugin and contract identity for the shared Node runtime owner.
pub const NODE_RUNTIME_PLUGIN_ID: &str = "rsi.node.runtime";
/// Minimum supported Node.js version (`>= 22.18.0`).
pub const MINIMUM_NODE_VERSION: (u32, u32, u32) = (22, 18, 0);
/// Maximum stdout bytes accepted from the startup version/architecture probe (1 MiB).
pub const MAXIMUM_PROBE_OUTPUT_BYTES: usize = 1024 * 1024;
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

/// Frozen native Node executable configuration. Environment is explicit and complete.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct NodeRuntimeConfiguration {
    /// Absolute native Node executable; validated before any probe or worker admission.
    pub node: PathBuf,
    /// Complete child environment. Node startup-injection variables are rejected.
    #[serde(default)]
    pub environment: Vec<(String, String)>,
}

impl NodeRuntimeConfiguration {
    /// Estimates heap bytes retained by this configuration for Meta's prepared-state budget.
    pub fn heap_bytes(&self) -> usize {
        self.node.capacity()
            + self.environment.capacity() * size_of::<(String, String)>()
            + self
                .environment
                .iter()
                .map(|(name, value)| name.capacity() + value.capacity())
                .sum::<usize>()
    }

    /// Validates static native configuration without starting or probing Node.
    ///
    /// # Errors
    /// Returns a diagnostic for a relative/batch Node path or invalid/injecting environment.
    pub fn validate(&self) -> Result<(), String> {
        if !self.node.is_absolute() {
            return Err("Node executable must be absolute".into());
        }
        if has_batch_extension(&self.node) {
            return Err("Node executable must be a native binary, not a batch script".into());
        }
        validate_node_environment_for_platform(&self.environment, cfg!(windows))
    }
}

/// Returns `true` when `path` ends with a Windows batch extension (`.cmd` or `.bat`).
pub fn has_batch_extension(path: &Path) -> bool {
    path.extension()
        .and_then(std::ffi::OsStr::to_str)
        .is_some_and(|ext| ext.eq_ignore_ascii_case("cmd") || ext.eq_ignore_ascii_case("bat"))
}

/// Validates allowlisted environment variable names, duplicate keys, and NUL-free values.
///
/// # Errors
/// Rejects variables outside the platform allowlist, duplicate keys, or NUL bytes.
pub fn validate_node_environment_for_platform(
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

fn check_executable(path: &Path, metadata: &std::fs::Metadata) -> Result<(), String> {
    if has_batch_extension(path) {
        return Err("Node executable must be a native binary, not a batch script".into());
    }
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
    Ok(())
}

async fn reap_child(child: &mut tokio::process::Child) {
    let _ = child.kill().await;
    let _ = child.wait().await;
}

/// Process-local supply published only after the bounded native Node probe succeeds.
#[derive(Debug)]
pub struct NodeRuntime {
    configuration: Arc<NodeRuntimeConfiguration>,
}

impl NodeRuntime {
    /// Validates and probes an operator-configured native Node binary before publishing it.
    ///
    /// # Errors
    /// Fails when the executable is missing, not regular/executable, a batch wrapper,
    /// times out, exceeds 1 MiB of stdout, or reports an unsupported version or architecture.
    pub async fn activate(configuration: NodeRuntimeConfiguration) -> Result<Self, String> {
        Self::activate_with_timeout(configuration, NODE_PROBE_TIMEOUT).await
    }

    async fn activate_with_timeout(
        mut configuration: NodeRuntimeConfiguration,
        timeout: Duration,
    ) -> Result<Self, String> {
        configuration.validate()?;
        let canonical = tokio::fs::canonicalize(&configuration.node)
            .await
            .map_err(|error| format!("Node executable is unavailable: {error}"))?;
        let metadata = tokio::fs::metadata(&canonical)
            .await
            .map_err(|error| format!("Node executable is unavailable: {error}"))?;
        check_executable(&canonical, &metadata)?;
        configuration.node = canonical;
        Self::probe(configuration, timeout).await
    }

    async fn probe(
        configuration: NodeRuntimeConfiguration,
        timeout: Duration,
    ) -> Result<Self, String> {
        let canonical = &configuration.node;
        let mut command = tokio::process::Command::new(canonical);
        if let Some(parent) = canonical.parent() {
            command.current_dir(parent);
        }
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
        let stdout = child.stdout.take().expect("piped probe stdout");
        let probe_result = tokio::time::timeout(timeout, async {
            let mut bytes = Vec::new();
            stdout
                .take(MAXIMUM_PROBE_OUTPUT_BYTES as u64 + 1)
                .read_to_end(&mut bytes)
                .await
                .map_err(|e| e.to_string())?;
            if bytes.len() > MAXIMUM_PROBE_OUTPUT_BYTES {
                return Err("Node probe output exceeds 1 MiB".to_owned());
            }
            let status = child.wait().await.map_err(|e| e.to_string())?;
            if !status.success() {
                return Err(format!("Node executable probe exited with status {status}"));
            }
            serde_json::from_slice::<NodeProbeOutput>(&bytes)
                .map_err(|e| format!("invalid Node probe result: {e}"))
        })
        .await;
        let probe = match probe_result {
            Ok(Ok(probe)) => probe,
            Ok(Err(error)) => {
                reap_child(&mut child).await;
                return Err(error);
            }
            Err(_) => {
                reap_child(&mut child).await;
                return Err(format!(
                    "Node executable probe timed out after {}s",
                    timeout.as_secs()
                ));
            }
        };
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
        Ok(Self {
            configuration: Arc::new(configuration),
        })
    }

    /// Frozen verified configuration shared with runtime worker consumers.
    pub fn configuration(&self) -> &Arc<NodeRuntimeConfiguration> {
        &self.configuration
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
        let configuration = NodeRuntimeConfiguration::deserialize(desired)
            .map_err(|error| MetaError::InvalidInput(error.to_string()))?;
        configuration.validate().map_err(MetaError::InvalidInput)?;
        let retained = size_of_val(&configuration) + configuration.heap_bytes();
        Ok(PreparedActivation::unchanged_with_state(
            configuration,
            retained,
        ))
    }

    async fn activate(&self, mut plan: ActivationPlan) -> rsi_meta::Result<()> {
        let configuration = plan.take_state::<NodeRuntimeConfiguration>()?;
        let runtime = Arc::new(
            NodeRuntime::activate(configuration)
                .await
                .map_err(MetaError::Activation)?,
        );
        plan.provide_local::<NodeRuntimeContract>(runtime)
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
        std::fs::write(&node, "#!/bin/sh\nprintf '%1048577s' ''\nexit 17\n").unwrap();
        std::fs::set_permissions(&node, std::fs::Permissions::from_mode(0o700)).unwrap();
        let config = NodeRuntimeConfiguration {
            node,
            environment: vec![],
        };
        config.validate().unwrap();
        let error = NodeRuntime::activate(config).await.unwrap_err();
        assert_eq!(error, "Node probe output exceeds 1 MiB");
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn probe_timeout_kills_and_reaps_child_without_zombie() {
        use std::os::unix::fs::PermissionsExt as _;
        let root = tempfile::tempdir().unwrap();
        let pid_file = root.path().join("probe.pid");
        let node = root.path().join("slow-probe");
        std::fs::write(
            &node,
            format!(
                "#!/bin/sh\necho $$ > '{}'\nexec /bin/sleep 60\n",
                pid_file.display()
            ),
        )
        .unwrap();
        std::fs::set_permissions(&node, std::fs::Permissions::from_mode(0o700)).unwrap();
        let config = NodeRuntimeConfiguration {
            node,
            environment: vec![("PATH".into(), "/usr/bin:/bin".into())],
        };
        config.validate().unwrap();
        let error = NodeRuntime::activate_with_timeout(config, Duration::from_millis(200))
            .await
            .unwrap_err();
        assert!(
            error.contains("timed out"),
            "expected timeout diagnostic, got: {error}"
        );
        if let Ok(raw) = std::fs::read_to_string(&pid_file)
            && let Ok(pid) = raw.trim().parse::<u32>()
        {
            let proc_stat = PathBuf::from(format!("/proc/{pid}/stat"));
            assert!(
                !proc_stat.exists(),
                "timed-out probe pid {pid} still exists (possible zombie): {:?}",
                std::fs::read_to_string(&proc_stat)
            );
        }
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
        let config = NodeRuntimeConfiguration {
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
        let cfg = NodeRuntimeConfiguration {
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

    #[cfg(unix)]
    #[tokio::test]
    async fn direct_activate_enforces_validation_before_spawning_probe() {
        use std::os::unix::fs::PermissionsExt as _;
        let root = tempfile::tempdir().unwrap();
        let marker = root.path().join("ran");
        let script = root.path().join("fake-node");
        let arch = expected_node_arch();
        std::fs::write(
            &script,
            format!(
                "#!/bin/sh\necho ran > '{}'\nprintf '{{\"version\":\"22.18.0\",\"arch\":\"{arch}\"}}'\n",
                marker.display()
            ),
        )
        .unwrap();
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o700)).unwrap();

        let bad_env = NodeRuntimeConfiguration {
            node: script.clone(),
            environment: vec![("TEST_VAR".into(), "test".into())],
        };
        assert!(NodeRuntime::activate(bad_env).await.is_err());
        assert!(
            !marker.exists(),
            "invalid environment must fail before spawning"
        );

        let rel = NodeRuntimeConfiguration {
            node: PathBuf::from("relative-node"),
            environment: vec![],
        };
        assert!(NodeRuntime::activate(rel).await.is_err());
        assert!(!marker.exists(), "relative path must fail before spawning");
    }
}
