//! Re-export shared Node runtime types and define `ProgramRuntimeSource` for `rsi.agent.program.runtime`.

pub use rsi_node_runtime::{
    MINIMUM_NODE_VERSION, NODE_RUNTIME_PLUGIN_ID, NodeRuntime, NodeRuntimeConfiguration,
    NodeRuntimeContract, NodeRuntimeFactory, expected_node_arch,
};
use serde::Deserialize;

/// Configuration accepted by `rsi.agent.program.runtime`.
#[derive(Clone, Debug, Deserialize)]
#[serde(untagged, deny_unknown_fields)]
pub enum ProgramRuntimeSource {
    /// Lazy discovery for a null program runtime configuration.
    Auto,
    /// Explicit standalone `ProgramConfiguration`.
    Direct(NodeRuntimeConfiguration),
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
            Self::Auto => Ok(()),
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

use rsi_node_runtime::{DiscoveredNode, StartupPath};
use rsi_tools_protocol::ToolExecution;
use std::{
    ffi::OsString,
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};
use tokio::{sync::Mutex, time::Instant};
use tokio_util::task::TaskTracker;

#[derive(Debug, Default)]
pub(super) enum Probe {
    #[default]
    Cold,
    Ready(DiscoveredNode),
    Failed(String, Instant),
}

#[derive(Debug)]
pub(super) enum LocalNode {
    Fixed(Arc<NodeRuntimeConfiguration>),
    Auto {
        search: Arc<StartupPath>,
        probe: Arc<Mutex<Probe>>,
    },
}

impl LocalNode {
    pub(super) fn automatic(search: Arc<StartupPath>) -> Self {
        Self::Auto {
            search,
            probe: Arc::default(),
        }
    }

    pub(super) async fn resolve(
        &self,
        execution: &ToolExecution,
        tasks: &TaskTracker,
    ) -> Result<(PathBuf, Vec<(OsString, OsString)>), String> {
        let lease = execution.execution_lease();
        let roots = lease
            .as_ref()
            .map_or(&[][..], |lease| lease.workspace_roots());
        self.local(&execution.policy().workspace, roots, tasks)
            .await
    }

    async fn local(
        &self,
        primary: &Path,
        roots: &[PathBuf],
        tasks: &TaskTracker,
    ) -> Result<(PathBuf, Vec<(OsString, OsString)>), String> {
        let resolved = |config: &NodeRuntimeConfiguration| {
            (
                config.node.clone(),
                config
                    .environment
                    .iter()
                    .map(|(key, value)| (key.into(), value.into()))
                    .collect(),
            )
        };
        match self {
            Self::Fixed(config) => Ok(resolved(config)),
            Self::Auto { search, probe } => loop {
                let mut state = probe.clone().lock_owned().await;
                match &*state {
                    Probe::Ready(node) => return node.configuration(roots, primary).map(resolved),
                    Probe::Failed(error, retry) if *retry > Instant::now() => {
                        return Err(error.clone());
                    }
                    Probe::Failed(..) | Probe::Cold => {}
                }
                let search = search.clone();
                let mut excluded = roots.to_vec();
                excluded.push(primary.to_owned());
                // Transfer the permit to the owner. A cancelled waiter drops
                // only its JoinHandle. Retirement still joins the probe.
                tasks
                    .spawn(async move {
                        *state = match search.discover(excluded).await {
                            Ok(node) => Probe::Ready(node),
                            Err(error) => {
                                Probe::Failed(error, Instant::now() + Duration::from_secs(5))
                            }
                        };
                    })
                    .await
                    .map_err(|e| e.to_string())?;
            },
        }
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::fs;
    use std::os::unix::fs::PermissionsExt;

    fn setup() -> (tempfile::TempDir, Arc<LocalNode>, PathBuf) {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().canonicalize().unwrap();
        let bin = dir.join("bin");
        fs::create_dir(&bin).unwrap();
        fs::set_permissions(&bin, fs::Permissions::from_mode(0o755)).unwrap();
        let search = StartupPath::new(&dir.join("tmp"), bin.as_os_str());
        (root, Arc::new(LocalNode::automatic(Arc::new(search))), bin)
    }

    fn probe(bin: &Path, wait: &str) {
        let node = bin.join("node");
        fs::write(
            &node,
            format!(
                r#"#!/bin/sh
echo probe >> calls
{wait}
printf '%s' '{{"version":"22.18.0","arch":"{}"}}'
"#,
                expected_node_arch()
            ),
        )
        .unwrap();
        fs::set_permissions(node, fs::Permissions::from_mode(0o755)).unwrap();
    }

    #[tokio::test]
    async fn cancelled_first_waiter_cannot_cancel_or_duplicate_the_probe() {
        let (_root, source, bin) = setup();
        probe(&bin, "while ! test -f release; do /bin/sleep 0.02; done");
        let tasks = TaskTracker::new();
        let workspace = bin.with_file_name("workspace");
        let calls = bin.join("calls");
        assert!(!calls.exists());
        let waiter = tokio::spawn({
            let tasks = tasks.clone();
            let source = source.clone();
            let workspace = workspace.clone();
            async move { source.local(&workspace, &[], &tasks).await }
        });
        tokio::time::timeout(Duration::from_secs(3), async {
            while !calls.exists() {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .unwrap();
        waiter.abort();
        assert!(waiter.await.unwrap_err().is_cancelled());
        fs::write(bin.join("release"), "").unwrap();
        let (a, b) = tokio::join!(
            source.local(&workspace, &[], &tasks),
            source.local(&workspace, &[], &tasks)
        );
        assert_eq!(a.unwrap().0, bin.join("node"));
        assert_eq!(b.unwrap().0, bin.join("node"));
        assert!(
            source
                .local(&workspace, std::slice::from_ref(&bin), &tasks)
                .await
                .is_err()
        );
        tasks.close();
        tasks.wait().await;
        assert_eq!(fs::read_to_string(calls).unwrap(), "probe\n");
    }

    #[tokio::test]
    async fn retry_after_cooldown_only_and_explicit_config_never_falls_back() {
        let (_root, source, bin) = setup();
        let tasks = TaskTracker::new();
        let workspace = bin.with_file_name("workspace");
        assert!(source.local(&workspace, &[], &tasks).await.is_err());
        probe(&bin, "");
        assert!(source.local(&workspace, &[], &tasks).await.is_err());
        assert!(!bin.join("calls").exists());
        tokio::time::pause();
        tokio::time::advance(Duration::from_secs(5)).await;
        tokio::time::resume();
        // resume() retains the advanced clock in this runtime.
        assert_eq!(
            source.local(&workspace, &[], &tasks).await.unwrap().0,
            bin.join("node")
        );
        for invalid in [
            r#"{"node":"relative"}"#,
            r#"{"node":"/x/node.cmd"}"#,
            r#"{"shared_node_runtime":false}"#,
            r#"{"shared_node_runtime":true,"node":"relative"}"#,
        ] {
            assert!(
                serde_json::from_str::<ProgramRuntimeSource>(invalid).is_err()
                    || serde_json::from_str::<ProgramRuntimeSource>(invalid)
                        .unwrap()
                        .validate()
                        .is_err()
            );
        }
    }
}
