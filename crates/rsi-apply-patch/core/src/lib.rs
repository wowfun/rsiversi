//! Linux structured apply-patch capability plugin.

#![deny(unsafe_code)]
#![warn(missing_docs)]
#![allow(clippy::missing_errors_doc)]

#[cfg(target_os = "linux")]
mod patch_engine;
mod unified;
pub use unified::unified_diff;

/// Inspect the bounded parser's source and move paths without opening the filesystem.
/// An invalid patch has no candidates for review.
#[cfg(target_os = "linux")]
pub fn review_paths(patch: &str) -> Vec<String> {
    patch_engine::review_paths(patch).unwrap_or_default()
}

/// Bounded parser-only entry for isolated fuzzing; never mutates files.
#[cfg(all(target_os = "linux", feature = "test-support"))]
pub fn exercise_patch_parser(bytes: &[u8]) -> Result<(), String> {
    if bytes.len() > MAXIMUM_APPLY_PATCH_BYTES {
        return Err("patch_too_large".into());
    }
    let document = std::str::from_utf8(bytes).map_err(|_| "invalid_utf8".to_owned())?;
    patch_engine::exercise_parser(document)
}

use async_trait::async_trait;
use rsi_meta::{ActivationPlan, ConfigValue, MetaError, PluginFactory, PreparedActivation};
use rsi_process::ProcessContract;
use rsi_tools_protocol::{ToolError, ToolRegistrarContract};
use std::ffi::OsString;
use std::path::{Path, PathBuf};

/// Maximum post-decode UTF-8 bytes in one apply-patch document.
pub const MAXIMUM_APPLY_PATCH_BYTES: usize = 2_000_000;

#[cfg(target_os = "linux")]
const APPLY_PATCH_HELPER_MARKER: &str = "--rsi-run-as-apply-patch";
#[cfg(target_os = "linux")]
const APPLY_PATCH_TOOL_TIMEOUT_MS: u64 = 45_000;
#[cfg(target_os = "linux")]
const HELPER_STDERR_CAPTURE_BYTES: usize = 64_000;
#[cfg(target_os = "linux")]
const HELPER_TERMINATION_GRACE_MS: u64 = 3_000;

#[cfg(target_os = "linux")]
#[derive(serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct HelperHeader {
    #[serde(skip_serializing_if = "Option::is_none")]
    workspace: Option<patch_engine::DirectoryIdentity>,
    version: u32,
    evidence_bytes: usize,
}

#[cfg(target_os = "linux")]
const MAXIMUM_HELPER_HEADER_BYTES: usize = 128;

/// Runs the hidden apply-patch helper only for its exact sole argv marker.
///
/// The caller must pass arguments after `argv[0]`. Non-matching invocations do
/// not read stdin or write output and return `None` for normal CLI dispatch.
#[cfg(target_os = "linux")]
pub fn maybe_run_apply_patch_helper(arguments: &[OsString]) -> Option<u8> {
    if !is_apply_patch_helper_invocation(arguments) {
        return None;
    }
    let root = match std::env::current_dir() {
        Ok(root) => root,
        Err(error) => {
            let response = patch_engine::rejection(
                "cwd_unavailable",
                format!("helper cwd is unavailable: {error}"),
            );
            return Some(write_helper_response(&response));
        }
    };
    Some(run_apply_patch_helper_io(
        &root,
        std::io::stdin().lock(),
        std::io::stdout().lock(),
    ))
}

/// Declines the Linux-only hidden helper dispatch on unsupported hosts.
#[cfg(not(target_os = "linux"))]
pub fn maybe_run_apply_patch_helper(_arguments: &[OsString]) -> Option<u8> {
    None
}

#[cfg(target_os = "linux")]
fn is_apply_patch_helper_invocation(arguments: &[OsString]) -> bool {
    arguments.len() == 1 && arguments[0] == APPLY_PATCH_HELPER_MARKER
}

#[cfg(target_os = "linux")]
fn run_apply_patch_helper_io(
    root: &Path,
    mut input: impl std::io::Read,
    mut output: impl std::io::Write,
) -> u8 {
    use std::io::Read as _;

    let mut bytes = Vec::new();
    let response = match input
        .by_ref()
        .take((MAXIMUM_APPLY_PATCH_BYTES + MAXIMUM_HELPER_HEADER_BYTES + 1) as u64)
        .read_to_end(&mut bytes)
    {
        Err(error) => patch_engine::rejection(
            "stdin_read_failed",
            format!("failed to read helper stdin: {error}"),
        ),
        Ok(_) if bytes.len() > MAXIMUM_APPLY_PATCH_BYTES + MAXIMUM_HELPER_HEADER_BYTES => {
            patch_engine::rejection(
                "patch_too_large",
                format!("patch exceeds {MAXIMUM_APPLY_PATCH_BYTES} UTF-8 bytes"),
            )
        }
        Ok(_) => execute_helper_input(root, &bytes),
    };
    u8::from(
        serde_json::to_writer(&mut output, &response)
            .and_then(|()| output.write_all(b"\n").map_err(serde_json::Error::io))
            .and_then(|()| output.flush().map_err(serde_json::Error::io))
            .is_err(),
    )
}

#[cfg(target_os = "linux")]
fn execute_helper_input(root: &Path, bytes: &[u8]) -> patch_engine::PatchHelperResponse {
    let Some(end) = bytes
        .iter()
        .take(MAXIMUM_HELPER_HEADER_BYTES)
        .position(|byte| *byte == b'\n')
    else {
        return patch_engine::rejection(
            "invalid_header",
            "helper input requires its bounded version-2 header",
        );
    };
    let Ok(header) = serde_json::from_slice::<HelperHeader>(&bytes[..end]) else {
        return patch_engine::rejection(
            "invalid_header",
            "helper header does not match its closed schema",
        );
    };
    if header.version != 2 || header.evidence_bytes > patch_engine::evidence::MAXIMUM_EVIDENCE_BYTES
    {
        return patch_engine::rejection(
            "invalid_header",
            "unsupported helper version or evidence allowance",
        );
    }
    match std::str::from_utf8(&bytes[end + 1..]) {
        Ok(patch) => patch_engine::apply_patch_with_budget(
            root,
            patch,
            header.evidence_bytes,
            header.workspace,
            &mut |_| {},
        ),
        Err(_) => patch_engine::rejection("invalid_utf8", "patch stdin must be UTF-8"),
    }
}

#[cfg(target_os = "linux")]
fn write_helper_response(response: &patch_engine::PatchHelperResponse) -> u8 {
    use std::io::Write as _;

    let stdout = std::io::stdout();
    let mut stdout = stdout.lock();
    u8::from(
        serde_json::to_writer(&mut stdout, response)
            .and_then(|()| stdout.write_all(b"\n").map_err(serde_json::Error::io))
            .and_then(|()| stdout.flush().map_err(serde_json::Error::io))
            .is_err(),
    )
}

/// Ordinary factory for the model-facing structured apply-patch tool.
#[derive(Clone, Debug)]
pub struct ApplyPatchToolFactory {
    helper: PathBuf,
}

impl ApplyPatchToolFactory {
    /// Creates a factory from one explicit absolute helper executable.
    pub fn new(helper: impl Into<PathBuf>) -> rsi_tools_protocol::Result<Self> {
        let helper = canonical_executable("apply-patch helper", &helper.into())?;
        Ok(Self { helper })
    }

    /// Returns the canonical helper executable frozen into this factory.
    pub fn executable(&self) -> &Path {
        &self.helper
    }
}

fn canonical_executable(kind: &str, path: &Path) -> rsi_tools_protocol::Result<PathBuf> {
    if !path.is_absolute() {
        return Err(ToolError::InvalidInput(format!(
            "{kind} program path must be absolute"
        )));
    }
    let resolved = std::fs::canonicalize(path)
        .map_err(|error| ToolError::InvalidInput(format!("{kind} is unavailable: {error}")))?;
    let metadata = resolved
        .metadata()
        .map_err(|error| ToolError::InvalidInput(format!("{kind} is unavailable: {error}")))?;
    if !metadata.is_file() {
        return Err(ToolError::InvalidInput(format!(
            "{kind} path must name a canonical regular executable file"
        )));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        if metadata.permissions().mode() & 0o111 == 0 {
            return Err(ToolError::InvalidInput(format!(
                "{kind} path must name a canonical regular executable file"
            )));
        }
    }
    Ok(resolved)
}

#[async_trait]
impl PluginFactory for ApplyPatchToolFactory {
    fn prepare(&self, desired: &ConfigValue) -> rsi_meta::Result<PreparedActivation> {
        if !desired.is_null() {
            return Err(MetaError::InvalidInput(
                "apply-patch tool configuration must be null".into(),
            ));
        }
        Ok(PreparedActivation::unchanged()
            .requiring_local::<ToolRegistrarContract>()
            .requiring_local::<ProcessContract>())
    }

    async fn activate(&self, plan: ActivationPlan) -> rsi_meta::Result<()> {
        activate_tool(&plan, self)
    }
}

#[cfg(target_os = "linux")]
use linux::activate_tool;

#[cfg(not(target_os = "linux"))]
fn activate_tool(_: &ActivationPlan, _: &ApplyPatchToolFactory) -> rsi_meta::Result<()> {
    Err(MetaError::Activation(
        "apply-patch requires Linux descriptor-relative filesystem semantics".into(),
    ))
}

#[cfg(target_os = "linux")]
mod linux {
    use super::{
        APPLY_PATCH_HELPER_MARKER, APPLY_PATCH_TOOL_TIMEOUT_MS, ActivationPlan,
        ApplyPatchToolFactory, HELPER_STDERR_CAPTURE_BYTES, HELPER_TERMINATION_GRACE_MS, MetaError,
        PathBuf, ProcessContract, ToolError, ToolRegistrarContract, patch_engine,
    };
    use async_trait::async_trait;
    use rsi_process::{Process, ProcessError, ProcessSpec};
    use rsi_tools_protocol::{
        ToolArguments, ToolContent, ToolDefinition, ToolExecution, ToolExecutor, ToolRegistration,
        ToolResult,
    };
    use serde::Deserialize;
    use serde_json::{Value, json};
    use std::sync::Arc;

    pub(super) fn activate_tool(
        plan: &ActivationPlan,
        factory: &ApplyPatchToolFactory,
    ) -> rsi_meta::Result<()> {
        let registrar = plan.local::<ToolRegistrarContract>()?;
        let process = plan.local::<ProcessContract>()?;
        let registration =
            apply_patch_registration(factory.helper.clone(), process).map_err(|error| {
                MetaError::Activation(format!("invalid apply-patch tool definition: {error}"))
            })?;
        let lease = registrar
            .register_batch(vec![registration])
            .map_err(|error| MetaError::Activation(error.to_string()))?;
        plan.defer(
            "release apply-patch Tool contribution lease",
            Box::new(move || {
                Box::pin(async move { lease.retire().map_err(|error| error.to_string()) })
            }),
        )
    }

    fn apply_patch_registration(
        helper: PathBuf,
        process: Arc<dyn Process>,
    ) -> rsi_tools_protocol::Result<ToolRegistration> {
        Ok(ToolRegistration {
            output: None,
            definition: ToolDefinition::new(
                "apply_patch",
                "Apply one bounded structured patch relative to the tool cwd. The helper preflights every operation; a later commit failure returns partial effects and is never replayed automatically.",
                json!({
                    "type":"object",
                    "properties":{"patch":{"type":"string"}},
                    "required":["patch"],
                    "additionalProperties":false
                }),
            )?,
            run_policy: rsi_tools_protocol::ToolRunPolicy::execution(
                std::time::Duration::from_millis(APPLY_PATCH_TOOL_TIMEOUT_MS),
            ),
            executor: Arc::new(ApplyPatchTool { helper, process }),
        })
    }

    #[derive(Debug, Deserialize)]
    #[serde(deny_unknown_fields)]
    struct ApplyPatchArguments<'a> {
        patch: &'a str,
    }

    #[derive(Debug)]
    struct ApplyPatchTool {
        helper: PathBuf,
        process: Arc<dyn Process>,
    }

    #[async_trait]
    impl ToolExecutor for ApplyPatchTool {
        async fn prepare(
            &self,
            arguments: &Value,
            execution: &ToolExecution,
        ) -> rsi_tools_protocol::Result<rsi_tools_protocol::ToolPlan> {
            let Ok(arguments) = ApplyPatchArguments::deserialize(arguments) else {
                return Ok(rsi_tools_protocol::ToolPlan::default());
            };
            if patch_engine::validate_patch_document(arguments.patch).is_err() {
                return Ok(rsi_tools_protocol::ToolPlan::default());
            }
            let native = || async { Ok((self.helper.clone(), vec![])) };
            let args = || vec![APPLY_PATCH_HELPER_MARKER.into()];
            if execution.classify_workspace_write()
                && execution
                    .policy()
                    .cwd
                    .starts_with(&execution.policy().workspace)
                && let Some(plan) =
                    patch_engine::workspace_plan(arguments.patch, &execution.policy().cwd).await
                && let Ok(process) = execution
                    .prepare_workspace_process("apply_patch", native(), args())
                    .await
            {
                return Ok(plan.with_process(process));
            }
            let process = execution
                .prepare_process("apply_patch", native(), args())
                .await?;
            Ok(rsi_tools_protocol::ToolPlan::default().with_process(process))
        }
        async fn execute(
            &self,
            arguments: ToolArguments,
            execution: ToolExecution,
        ) -> rsi_tools_protocol::Result<ToolResult> {
            let arguments: ApplyPatchArguments<'_> = match arguments.decode() {
                Ok(arguments) => arguments,
                Err(_) => {
                    return error_result(
                        "invalid_arguments",
                        "arguments must be an object containing only the required string field `patch`",
                    );
                }
            };
            let confined = match execution.take_prepared_process() {
                Ok(process) => process,
                // Invalid text receives no process. Explain that refusal without
                // rescanning every admitted document on the way to the helper.
                Err(error) => {
                    return match patch_engine::validate_patch_document(arguments.patch) {
                        Err(failure) => error_result(&failure.code, failure.message),
                        Ok(()) => Err(error),
                    };
                }
            };
            let evidence_bytes = execution
                .extension::<rsi_tools_protocol::ToolEvidenceBudget>()
                .map_or(patch_engine::evidence::MAXIMUM_EVIDENCE_BYTES, |budget| {
                    budget.maximum_bytes()
                })
                .min(patch_engine::evidence::MAXIMUM_EVIDENCE_BYTES);
            let guard = execution.extension::<patch_engine::WorkspaceGuard>();
            let stdin = helper_input(
                arguments.patch,
                evidence_bytes,
                guard.as_ref().map(|g| g.identity),
            )?;
            let spec = ProcessSpec {
                capture: None,
                process: confined,
                stdin,
                stdout_max_bytes: rsi_process::MAXIMUM_PROCESS_STREAM_BYTES,
                stderr_max_bytes: HELPER_STDERR_CAPTURE_BYTES,
                termination_grace_ms: HELPER_TERMINATION_GRACE_MS,
            };
            let managed =
                match rsi_tools_protocol::ToolProcess::spawn(spec, self.process.as_ref()).await {
                    Ok(managed) => managed,
                    Err(error) => return process_error_result(&error),
                };
            let waiting = managed.clone();
            let outcome = tokio::select! {
                biased;
                outcome = waiting.wait() => outcome,
                () = execution.cancellation.cancelled() => {
                    managed.terminate();
                    let _outcome = managed.wait().await;
                    return Err(ToolError::OutcomeUnknown);
                }
            };
            let Ok(outcome) = outcome else {
                return Err(ToolError::OutcomeUnknown);
            };
            if outcome.exit_code != Some(0) || outcome.signal.is_some() {
                return Err(ToolError::OutcomeUnknown);
            }
            let (Ok(stdout), Ok(stderr)) =
                (managed.stdout().read_from(0), managed.stderr().read_from(0))
            else {
                return Err(ToolError::OutcomeUnknown);
            };
            if stdout.lossy || stderr.lossy {
                return Err(ToolError::OutcomeUnknown);
            }
            if !stderr.bytes.is_empty() {
                return Err(ToolError::OutcomeUnknown);
            }
            let response = match parse_helper_response(&stdout.bytes) {
                Ok(response)
                    if response
                        .evidence
                        .validate(&response.effects, evidence_bytes)
                        .is_ok() =>
                {
                    response
                }
                _ => {
                    return Err(ToolError::OutcomeUnknown);
                }
            };
            let is_error = response.status != patch_engine::PatchStatus::Applied;
            let text = serde_json::to_string(&json!({
                "status": response.status,
                "delta_exact": response.delta_exact,
                "effects": response.effects,
                "fuzzy_matches": response.fuzzy_matches,
                "failure": response.failure,
            }))
            .map_err(|error| ToolError::Execution(error.to_string()))?;
            let value = serde_json::to_value(response)
                .map_err(|error| ToolError::Execution(error.to_string()))?;
            result_with_text(value, text, is_error)
        }
    }

    fn helper_input(
        patch: &str,
        evidence_bytes: usize,
        workspace: Option<patch_engine::DirectoryIdentity>,
    ) -> rsi_tools_protocol::Result<Vec<u8>> {
        let mut bytes = serde_json::to_vec(&super::HelperHeader {
            version: 2,
            workspace,
            evidence_bytes,
        })
        .map_err(|error| ToolError::Execution(error.to_string()))?;
        bytes.push(b'\n');
        bytes.extend_from_slice(patch.as_bytes());
        Ok(bytes)
    }

    fn parse_helper_response(
        bytes: &[u8],
    ) -> rsi_tools_protocol::Result<patch_engine::PatchHelperResponse> {
        let Some(json) = bytes.strip_suffix(b"\n") else {
            return Err(ToolError::Execution(
                "apply-patch helper stdout lacked its sole final LF; invocation was not replayed"
                    .into(),
            ));
        };
        if json.is_empty() || json.contains(&b'\n') || json.contains(&b'\r') {
            return Err(ToolError::Execution(
                "apply-patch helper stdout was not exactly one JSON line; invocation was not replayed"
                    .into(),
            ));
        }
        let response: patch_engine::PatchHelperResponse =
            serde_json::from_slice(json).map_err(|_| {
                ToolError::Execution(
                    "apply-patch helper stdout was invalid JSON; invocation was not replayed"
                        .into(),
                )
            })?;
        response.validate().map_err(|message| {
            ToolError::Execution(format!(
                "apply-patch helper response was invalid ({message}); invocation was not replayed"
            ))
        })?;
        Ok(response)
    }

    fn process_error_result(error: &ProcessError) -> rsi_tools_protocol::Result<ToolResult> {
        let code = match error {
            ProcessError::OutcomeUnknown => return Err(ToolError::OutcomeUnknown),
            ProcessError::Capacity => "process_capacity",
            ProcessError::ShuttingDown => "process_shutting_down",
            ProcessError::Unsupported => "process_unsupported",
            ProcessError::SettlementTimeout => "process_settlement_timeout",
            ProcessError::ShutdownTimeout => "process_shutdown_timeout",
            ProcessError::InvalidInput(_)
            | ProcessError::Sandbox(_)
            | ProcessError::Spawn(_)
            | ProcessError::Io(_)
            | ProcessError::Api(_) => "process_error",
        };
        error_result(code, error.to_string())
    }

    fn error_result(
        code: &str,
        message: impl Into<String>,
    ) -> rsi_tools_protocol::Result<ToolResult> {
        let message = message.into();
        result_with_text(json!({"code":code,"message":message}), message, true)
    }

    fn result_with_text(
        value: Value,
        text: String,
        is_error: bool,
    ) -> rsi_tools_protocol::Result<ToolResult> {
        ToolResult::new(value, vec![ToolContent::Text { text }], is_error)
    }

    #[cfg(test)]
    mod tests {
        #![allow(clippy::wildcard_imports)]

        use super::*;

        #[test]
        fn helper_response_parser_rejects_extra_lines_and_invalid_status_shapes() {
            assert!(parse_helper_response(b"{}\nextra\n").is_err());
            assert!(parse_helper_response(b"{}").is_err());
            let invalid = serde_json::json!({
                "status":"applied",
                "delta_exact":true,
                "effects":[],
                "fuzzy_matches":[],
                "failure":null
            });
            let mut line = serde_json::to_vec(&invalid).unwrap();
            line.push(b'\n');
            assert!(parse_helper_response(&line).is_err());
        }

        #[test]
        fn helper_response_parser_rejects_unknown_effect_kinds() {
            let unknown_effect = serde_json::json!({
                "status":"applied",
                "delta_exact":true,
                "effects":[{
                    "operation":0,
                    "kind":"overwrite",
                    "path":"target.txt",
                    "bytes_before":0,
                    "bytes_after":1
                }],
                "fuzzy_matches":[],
                "failure":null
            });
            let mut line = serde_json::to_vec(&unknown_effect).unwrap();
            line.push(b'\n');
            assert!(parse_helper_response(&line).is_err());
        }
    }
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    #![allow(clippy::wildcard_imports)]

    use super::*;
    use std::fmt::Write as _;

    fn framed(patch: &[u8]) -> Vec<u8> {
        let mut bytes = b"{\"version\":2,\"evidence_bytes\":32768}\n".to_vec();
        bytes.extend_from_slice(patch);
        bytes
    }

    #[test]
    fn helper_dispatch_requires_the_exact_sole_marker() {
        assert!(is_apply_patch_helper_invocation(&[OsString::from(
            APPLY_PATCH_HELPER_MARKER
        )]));
        assert!(!is_apply_patch_helper_invocation(&[]));
        assert!(!is_apply_patch_helper_invocation(&[
            OsString::from(APPLY_PATCH_HELPER_MARKER),
            OsString::from("extra"),
        ]));
    }

    #[test]
    fn helper_io_returns_one_json_line_for_applied_and_rejected_outcomes() {
        let root = tempfile::tempdir().unwrap();
        let mut applied_output = Vec::new();
        assert_eq!(
            run_apply_patch_helper_io(
                root.path(),
                framed(b"*** Begin Patch\n*** Add File: added.txt\n+value\n*** End Patch\n")
                    .as_slice(),
                &mut applied_output,
            ),
            0
        );
        assert!(applied_output.ends_with(b"\n"));
        let applied: patch_engine::PatchHelperResponse =
            serde_json::from_slice(&applied_output[..applied_output.len() - 1]).unwrap();
        assert_eq!(applied.status, patch_engine::PatchStatus::Applied);

        let mut rejected_output = Vec::new();
        assert_eq!(
            run_apply_patch_helper_io(
                root.path(),
                framed(b"not a patch").as_slice(),
                &mut rejected_output,
            ),
            0
        );
        let rejected: patch_engine::PatchHelperResponse =
            serde_json::from_slice(&rejected_output[..rejected_output.len() - 1]).unwrap();
        assert_eq!(rejected.status, patch_engine::PatchStatus::Rejected);
        assert!(rejected.effects.is_empty());
    }

    #[test]
    fn helper_io_rejects_invalid_utf8_and_input_over_the_budget() {
        let root = tempfile::tempdir().unwrap();
        for (input, code) in [
            (vec![0xff], "invalid_utf8"),
            (vec![b'x'; MAXIMUM_APPLY_PATCH_BYTES + 1], "patch_too_large"),
        ] {
            let mut output = Vec::new();
            assert_eq!(
                run_apply_patch_helper_io(root.path(), framed(&input).as_slice(), &mut output),
                0
            );
            let response: patch_engine::PatchHelperResponse =
                serde_json::from_slice(&output[..output.len() - 1]).unwrap();
            assert_eq!(response.status, patch_engine::PatchStatus::Rejected);
            assert_eq!(response.failure.unwrap().code, code);
        }
    }

    #[test]
    fn helper_io_charges_only_directories_the_patch_may_create() {
        let root = tempfile::tempdir().unwrap();
        let mut patch = String::from("*** Begin Patch\n");
        for index in 0..130 {
            let parent = format!("tree-{index:03}/one/two/three/four");
            std::fs::create_dir_all(root.path().join(&parent)).unwrap();
            writeln!(patch, "*** Add File: {parent}/file.txt\n+value").unwrap();
        }
        patch.push_str("*** End Patch\n");

        let mut output = Vec::new();
        assert_eq!(
            run_apply_patch_helper_io(
                root.path(),
                framed(patch.as_bytes()).as_slice(),
                &mut output
            ),
            0
        );
        let response: patch_engine::PatchHelperResponse =
            serde_json::from_slice(&output[..output.len() - 1]).unwrap();

        assert_eq!(response.status, patch_engine::PatchStatus::Applied);
        assert_eq!(response.effects.len(), 130);
        assert!(
            response
                .effects
                .iter()
                .all(|effect| effect.kind == patch_engine::PatchEffectKind::Add)
        );
    }
}
