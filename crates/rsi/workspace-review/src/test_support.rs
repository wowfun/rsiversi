use rsi_meta::{ResolvedFactory, Runtime, UpdateMode};
use rsi_sandbox::SandboxMode;
use std::{path::Path, sync::Arc};

pub(super) async fn install_process(runtime: &Runtime) -> rsi_meta::FiberHandle {
    runtime
        .root()
        .apply(
            ResolvedFactory::linked(
                "process",
                "test",
                UpdateMode::Replayable,
                Arc::new(rsi_process_local::ProcessLocalFactory),
            ),
            serde_json::json!({}),
        )
        .await
        .unwrap()
}

pub(super) fn git_command(program: &Path, root: &Path, args: &[&str]) {
    let output = std::process::Command::new(program)
        .current_dir(root)
        .args(["-c", "maintenance.auto=false", "-c", "gc.auto=0"])
        .args(args)
        .envs(crate::SOURCE_GIT_ENVIRONMENT.iter().copied())
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[derive(Debug)]
pub(super) struct TestSandbox;
#[async_trait::async_trait]
impl rsi_sandbox::Sandbox for TestSandbox {
    async fn workspace_read(
        &self,
        request: rsi_sandbox::WorkspaceReadRequest,
    ) -> rsi_sandbox::Result<rsi_sandbox::WorkspaceReadScope> {
        rsi_sandbox::WorkspaceReadScope::new(request, rsi_sandbox::SandboxGeneration::default())
    }
    async fn confine_source_reader(
        &self,
        request: rsi_sandbox::ProcessRequest,
    ) -> rsi_sandbox::Result<rsi_sandbox::ConfinedProcess> {
        assert_eq!(request.mode, SandboxMode::ReadOnly);
        self.confine(request).await
    }
    async fn confine(
        &self,
        request: rsi_sandbox::ProcessRequest,
    ) -> rsi_sandbox::Result<rsi_sandbox::ConfinedProcess> {
        assert!(matches!(
            request.mode,
            SandboxMode::ReadOnly | SandboxMode::WorkspaceWrite
        ));
        assert_eq!(request.cwd, request.workspace);
        Ok(rsi_sandbox::ConfinedProcess {
            program: request.program,
            arguments: request.arguments.into_iter().map(Into::into).collect(),
            cwd: request.cwd,
            stdio: request.stdio,
            stamp: rsi_sandbox::EnforcementStamp {
                extra_workspaces: vec![],
                requested: request.mode,
                backend: rsi_sandbox::SandboxBackend::Unconfined,
                filesystem: rsi_sandbox::SandboxFileSystem::Unconfined,
                scratch: rsi_sandbox::SandboxScratch::Host,
                network: rsi_sandbox::SandboxNetwork::Host,
                workspace: request.workspace,
            },
            owner: None,
        })
    }
}
