//! Shared Node binary verification, strict environment allowlist, and `rsi.node.runtime` contract.
use crate::ProgramConfiguration;
use async_trait::async_trait;
use rsi_meta::{
    ActivationPlan, ConfigValue, LocalContract, MetaError, PluginFactory, PreparedActivation,
};
use serde::Deserialize;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;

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

/// Returns whether `name` is permitted in an explicit Node child environment on the current OS.
pub fn is_allowed_node_environment_variable(name: &str) -> bool {
    is_allowed_for_platform(name, cfg!(windows))
}

fn is_allowed_for_platform(name: &str, windows: bool) -> bool {
    if windows {
        WINDOWS_ALLOWED_ENVIRONMENT
            .iter()
            .any(|allowed| name.eq_ignore_ascii_case(allowed))
    } else {
        UNIX_ALLOWED_ENVIRONMENT.contains(&name)
    }
}

pub(crate) fn has_batch_extension(path: &Path) -> bool {
    path.extension()
        .and_then(std::ffi::OsStr::to_str)
        .is_some_and(|ext| ext.eq_ignore_ascii_case("cmd") || ext.eq_ignore_ascii_case("bat"))
}

/// Validates an explicit Node child environment against injection rules and platform allowlists.
///
/// # Errors
/// Rejects empty keys, `=`, NUL, duplicate keys, `NODE_*`/`LD_*`/`DYLD_*`, and unallowlisted keys.
pub fn validate_node_environment_for_platform(
    environment: &[(String, String)],
    windows: bool,
) -> Result<(), String> {
    let mut seen = BTreeSet::new();
    for (name, value) in environment {
        if name.is_empty() || name.contains(['=', '\0']) || value.contains('\0') {
            return Err("invalid or injecting program environment variable".into());
        }
        let upper = name.to_ascii_uppercase();
        if upper.starts_with("NODE_") || upper.starts_with("LD_") || upper.starts_with("DYLD_") {
            return Err("invalid or injecting program environment variable".into());
        }
        let dedup_key = if windows { upper } else { name.clone() };
        if !seen.insert(dedup_key) {
            return Err("duplicate program environment variable".into());
        }
        if !is_allowed_for_platform(name, windows) {
            return Err(format!(
                "program environment variable `{name}` is not in the platform allowlist"
            ));
        }
    }
    Ok(())
}

/// Parse `"major.minor.patch"` (ignoring optional `-prerelease` or `+build` metadata).
pub fn parse_node_version(raw: &str) -> Result<(u32, u32, u32), String> {
    let trimmed = raw.strip_prefix('v').unwrap_or(raw);
    let core = trimmed
        .split(['-', '+'])
        .next()
        .ok_or_else(|| format!("invalid Node version `{raw}`"))?;
    let mut parts = core.split('.');
    let major = parts
        .next()
        .and_then(|part| part.parse::<u32>().ok())
        .ok_or_else(|| format!("invalid Node major version `{raw}`"))?;
    let minor = parts
        .next()
        .and_then(|part| part.parse::<u32>().ok())
        .ok_or_else(|| format!("invalid Node minor version `{raw}`"))?;
    let patch = parts
        .next()
        .and_then(|part| part.parse::<u32>().ok())
        .ok_or_else(|| format!("invalid Node patch version `{raw}`"))?;
    if parts.next().is_some() {
        return Err(format!("invalid Node version `{raw}`"));
    }
    Ok((major, minor, patch))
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

/// Verified Node binary metadata captured during `rsi.node.runtime` activation.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct VerifiedNodeBinary {
    /// Canonical path to the verified regular executable file.
    pub executable: PathBuf,
    /// Verified `process.versions.node` string (`>= 22.18.0`).
    pub version: String,
    /// Verified `process.arch` matching the host binary architecture.
    pub arch: String,
}

/// Shared verified Node runtime consumed by `rsi.agent.program.runtime` and `rsi.plugin.host`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct NodeRuntime {
    configuration: ProgramConfiguration,
    verified: VerifiedNodeBinary,
}

impl NodeRuntime {
    /// Verifies static configuration, regular executable permissions, version `>= 22.18.0`, and arch.
    ///
    /// # Errors
    /// Returns a human-readable diagnostic when the executable is missing, not a regular executable,
    /// wrong architecture, older than `22.18.0`, or fails probing within 5 seconds.
    pub async fn verify_configuration(
        configuration: &ProgramConfiguration,
    ) -> Result<Self, String> {
        configuration.validate()?;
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
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        let child = command
            .spawn()
            .map_err(|error| format!("failed to launch Node executable for probe: {error}"))?;
        let output = tokio::time::timeout(NODE_PROBE_TIMEOUT, child.wait_with_output())
            .await
            .map_err(|_| "Node executable probe timed out after 5s".to_owned())?
            .map_err(|error| format!("Node executable probe failed: {error}"))?;
        if !output.status.success() {
            return Err(format!(
                "Node executable probe exited with status {}",
                output.status
            ));
        }
        let probe: NodeProbeOutput = serde_json::from_slice(&output.stdout)
            .map_err(|error| format!("invalid Node probe output: {error}"))?;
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
        let mut resolved = configuration.clone();
        resolved.node.clone_from(&canonical);
        Ok(Self {
            configuration: resolved,
            verified: VerifiedNodeBinary {
                executable: canonical,
                version: probe.version,
                arch: probe.arch,
            },
        })
    }

    /// Frozen configuration with canonicalized `node` path and validated allowlisted environment.
    pub const fn configuration(&self) -> &ProgramConfiguration {
        &self.configuration
    }

    /// Verified Node binary identity, version, and architecture.
    pub const fn verified(&self) -> &VerifiedNodeBinary {
        &self.verified
    }

    /// Canonical path to the verified `node` binary.
    pub fn executable(&self) -> &Path {
        &self.verified.executable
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
        let configuration: ProgramConfiguration = serde_json::from_value(desired.clone())
            .map_err(|error| MetaError::InvalidInput(error.to_string()))?;
        configuration.validate().map_err(MetaError::InvalidInput)?;
        let encoded_bytes = serde_json::to_vec(desired)
            .map_err(|error| MetaError::InvalidInput(error.to_string()))?
            .len();
        Ok(PreparedActivation::with_state(
            desired.clone(),
            configuration,
            encoded_bytes,
        ))
    }

    async fn activate(&self, mut plan: ActivationPlan) -> rsi_meta::Result<()> {
        let configuration = plan.take_state::<ProgramConfiguration>()?;
        let runtime = Arc::new(
            NodeRuntime::verify_configuration(&configuration)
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
    }
}
