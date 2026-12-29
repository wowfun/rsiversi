//! An exact native capability tuple with explicit program and environment selection.
#![forbid(unsafe_code)]
#![warn(missing_docs)]
#![allow(clippy::missing_errors_doc)]

use async_trait::async_trait;
use rsi_execution::{
    BackendPlan, ExecutionBackend, ExecutionLocation, ExecutionPin, ExecutionProvider,
    ResolvedProgram,
};
use rsi_files_protocol::Files;
use rsi_process::{
    DuplexProcess, DuplexProcessSpec, ManagedDuplexProcess, ManagedProcess, ManagedPtyProcess,
    Process, ProcessError, ProcessSpec, PtyProcess, PtyProcessSpec, Result,
};
use rsi_sandbox::{
    ProcessRequest, Sandbox, SandboxError, WorkspaceReadRequest, WorkspaceReadScope,
};
use std::{collections::BTreeMap, sync::Arc};

/// Explicit providers frozen together by native composition.
#[derive(Debug)]
pub struct NativeCapabilities {
    /// Exact sandbox generation.
    pub sandbox: Arc<dyn Sandbox>,
    /// Batch process generation.
    pub process: Arc<dyn Process>,
    /// Ongoing byte process generation.
    pub duplex: Arc<dyn DuplexProcess>,
    /// Native terminal generation.
    pub pty: Arc<dyn PtyProcess>,
    /// Native directory-handle reader generation.
    pub files: Arc<dyn Files>,
}

#[derive(Debug)]
struct NativeBackend {
    capabilities: NativeCapabilities,
    programs: Arc<BTreeMap<String, ResolvedProgram>>,
}

/// Freezes native providers and a finite explicit program catalog into a Local provider.
/// Program paths are absolute invocation spellings; Sandbox owns filesystem admission.
/// At most 128 selectors and 1 MiB of aggregate child environment are retained.
pub fn provider(
    host_epoch: rsi_execution::HostEpoch,
    capabilities: NativeCapabilities,
    programs: Arc<BTreeMap<String, ResolvedProgram>>,
) -> Result<ExecutionProvider> {
    validate_catalog(&programs)?;
    ExecutionProvider::new(
        host_epoch,
        ExecutionLocation::Local,
        0,
        0,
        Arc::new(NativeBackend {
            capabilities,
            programs,
        }),
    )
}

fn validate_catalog(programs: &BTreeMap<String, ResolvedProgram>) -> Result<()> {
    if programs.len() > 128 {
        return Err(ProcessError::Capacity);
    }
    let mut environment_bytes = 0usize;
    for (selector, program) in programs {
        if selector.is_empty() || selector.len() > 128 || selector.chars().any(char::is_control) {
            return Err(ProcessError::InvalidInput(
                "invalid native program selector or path".into(),
            ));
        }
        environment_bytes += validate_program(program)?;
        if environment_bytes > rsi_process::MAXIMUM_PROCESS_ENVIRONMENT_BYTES {
            return Err(ProcessError::Capacity);
        }
    }
    Ok(())
}

fn validate_program(program: &ResolvedProgram) -> Result<usize> {
    rsi_process::validate_program_path(&program.program)?;
    rsi_process::validate_environment(&program.environment)
}

fn sandbox_error(error: SandboxError) -> ProcessError {
    match error {
        SandboxError::Capacity => ProcessError::Capacity,
        other => ProcessError::Sandbox(other),
    }
}

fn canonical_directory(path: &str) -> Result<String> {
    if !std::path::Path::new(path).is_absolute() {
        return Err(ProcessError::InvalidInput(
            "native execution path must be absolute".into(),
        ));
    }
    let unavailable = |_| ProcessError::Io("execution directory is unavailable".into());
    let canonical = std::fs::canonicalize(path).map_err(unavailable)?;
    if !std::fs::symlink_metadata(&canonical)
        .map_err(unavailable)?
        .is_dir()
    {
        return Err(ProcessError::InvalidInput(
            "execution path is not a directory".into(),
        ));
    }
    rsi_workspace_path::canonical_native_path(canonical)
        .into_os_string()
        .into_string()
        .map_err(|_| ProcessError::InvalidInput("execution path is not UTF-8".into()))
}

/// Resolve admitted directory candidates on this machine in one blocking operation.
pub async fn canonicalize_directories(paths: Vec<String>) -> Result<Vec<Option<String>>> {
    tokio::task::spawn_blocking(move || {
        paths
            .into_iter()
            .map(|path| canonical_directory(&path).ok())
            .collect()
    })
    .await
    .map_err(|_| ProcessError::OutcomeUnknown)
}

#[async_trait]
impl ExecutionBackend for NativeBackend {
    async fn canonicalize(&self, path: &str) -> Result<String> {
        let path = path.to_owned();
        tokio::task::spawn_blocking(move || canonical_directory(&path))
            .await
            .map_err(|_| ProcessError::OutcomeUnknown)?
    }
    async fn canonicalize_directories(&self, paths: Vec<String>) -> Result<Vec<Option<String>>> {
        canonicalize_directories(paths).await
    }
    async fn resolve_program(&self, selector: &str) -> Result<ResolvedProgram> {
        self.programs
            .get(selector)
            .cloned()
            .ok_or(ProcessError::Unsupported)
    }
    async fn resolve_local_program(&self, program: ResolvedProgram) -> Result<ResolvedProgram> {
        validate_program(&program)?;
        Ok(program)
    }
    async fn prepare(
        &self,
        request: ProcessRequest,
        mut environment: Vec<(std::ffi::OsString, std::ffi::OsString)>,
        extra_workspaces: Vec<std::path::PathBuf>,
    ) -> Result<BackendPlan> {
        let process = self
            .capabilities
            .sandbox
            .confine_workspace(request, extra_workspaces)
            .await
            .map_err(sandbox_error)?;
        if process.prepare_environment(&mut environment) {
            rsi_process::validate_environment(&environment)?;
        }
        Ok(BackendPlan::native(process, environment))
    }
    async fn prepare_source_reader(
        &self,
        request: ProcessRequest,
        mut environment: Vec<(std::ffi::OsString, std::ffi::OsString)>,
    ) -> Result<BackendPlan> {
        let process = self
            .capabilities
            .sandbox
            .confine_source_reader(request)
            .await
            .map_err(sandbox_error)?;
        if process.prepare_environment(&mut environment) {
            rsi_process::validate_environment(&environment)?;
        }
        Ok(BackendPlan::native(process, environment))
    }
    async fn spawn(
        &self,
        spec: ProcessSpec<BackendPlan>,
        pin: ExecutionPin,
    ) -> Result<ManagedProcess> {
        let spec = spec.try_map_process(|plan| pin.native_launch(plan))?;
        self.capabilities.process.spawn(spec).await
    }
    async fn spawn_duplex(
        &self,
        spec: DuplexProcessSpec<BackendPlan>,
        pin: ExecutionPin,
    ) -> Result<ManagedDuplexProcess> {
        let spec = spec.try_map_process(|plan| pin.native_launch(plan))?;
        self.capabilities.duplex.spawn(spec).await
    }
    async fn spawn_pty(
        &self,
        spec: PtyProcessSpec<BackendPlan>,
        pin: ExecutionPin,
    ) -> Result<ManagedPtyProcess> {
        let spec = spec.try_map_process(|plan| pin.native_launch(plan))?;
        self.capabilities.pty.spawn(spec).await
    }
    async fn workspace_read(&self, request: WorkspaceReadRequest) -> Result<WorkspaceReadScope> {
        self.capabilities
            .sandbox
            .workspace_read(request)
            .await
            .map_err(sandbox_error)
    }
    fn files(&self) -> Arc<dyn Files> {
        self.capabilities.files.clone()
    }
}

#[cfg(test)]
mod preparation_errors {
    use super::*;
    #[test]
    fn program_capture_bounds_paths_and_environment_without_accessing_the_file() {
        let mut program = ResolvedProgram {
            program: if cfg!(windows) {
                r"C:\not-created\command.exe".into()
            } else {
                "/not-created/command".into()
            },
            environment: vec![("KEPT".into(), "value".into())],
        };
        assert_eq!(validate_program(&program), Ok(9));
        let original = program.program.clone();
        for invalid in [
            "relative".into(),
            format!("{}\0suffix", original.display()).into(),
            format!(
                "{}{}",
                original.display(),
                "x".repeat(rsi_sandbox::MAXIMUM_SANDBOX_PLAN_BYTES)
            )
            .into(),
        ] {
            program.program = invalid;
            assert!(validate_program(&program).is_err());
        }
        program.program = original;
        program
            .environment
            .push(("BAD=NAME".into(), "value".into()));
        assert!(validate_program(&program).is_err());
    }

    #[test]
    fn catalog_limit_counts_retained_bytes_without_per_launch_framing() {
        let mut catalog = ["one", "two"]
            .map(|selector| {
                (
                    selector.to_owned(),
                    ResolvedProgram {
                        program: std::env::current_exe().unwrap(),
                        environment: vec![(
                            "X".into(),
                            "x".repeat(rsi_process::MAXIMUM_PROCESS_ENVIRONMENT_BYTES / 2 - 1)
                                .into(),
                        )],
                    },
                )
            })
            .into_iter()
            .collect::<BTreeMap<_, _>>();
        validate_catalog(&catalog).unwrap();
        catalog.get_mut("two").unwrap().environment[0].1.push("x");
        assert_eq!(validate_catalog(&catalog), Err(ProcessError::Capacity));
    }

    #[test]
    fn sandbox_preparation_preserves_capacity_and_typed_causes() {
        assert!(matches!(
            sandbox_error(SandboxError::Capacity),
            ProcessError::Capacity
        ));
        assert!(matches!(
            sandbox_error(SandboxError::Preparation),
            ProcessError::Sandbox(SandboxError::Preparation)
        ));
        let cause = SandboxError::Probe("SetNamedSecurityInfoW: access denied (5)".into());
        assert_eq!(sandbox_error(cause.clone()), ProcessError::Sandbox(cause));
    }
}
