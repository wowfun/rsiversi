use super::{
    ShellServices,
    jobs::ShellJobRequest,
    output::{
        error_result, foreground_output, foreground_result, jobs_error_result,
        process_error_result, result_with_text,
    },
};
use crate::{
    DEFAULT_SHELL_TIMEOUT_MS, MAXIMUM_SHELL_COMMAND_BYTES, MAXIMUM_SHELL_TIMEOUT_MS,
    SHELL_STREAM_CAPTURE_BYTES, SHELL_TERMINATION_GRACE_MS, SHELL_TOOL_TIMEOUT_MS,
};
use async_trait::async_trait;
use rsi_jobs::{JobRequest, JobStatus, JobSubmission};
use rsi_process::{ProcessError, ProcessOutcome, ProcessRead, ProcessSpec};
use rsi_tools_protocol::{
    ToolArguments, ToolDefinition, ToolError, ToolExecution, ToolExecutor, ToolProcess,
    ToolRegistration, ToolResult,
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{sync::Arc, time::Duration};

pub(super) fn registration(
    services: Arc<ShellServices>,
) -> rsi_tools_protocol::Result<ToolRegistration> {
    Ok(ToolRegistration {
        output: None,
        definition: ToolDefinition::new(
            services.kind.name(),
            services.kind.description(),
            json!({
                "type":"object",
                "properties":{
                    "command":{"type":"string","maxLength":MAXIMUM_SHELL_COMMAND_BYTES},
                    "description":{"type":"string","minLength":1,"maxLength":rsi_jobs::MAXIMUM_JOB_LABEL_BYTES},
                    "foreground_wait_ms":{"type":"integer","minimum":1,"maximum":MAXIMUM_SHELL_TIMEOUT_MS},
                    "hard_execution_limit_ms":{"type":"integer","minimum":1,"maximum":MAXIMUM_SHELL_TIMEOUT_MS},
                    "run_in_background":{"type":"boolean"}
                },
                "required":["command"],
                "additionalProperties":false
            }),
        )?
        .with_program_role(rsi_tools_protocol::ToolProgramRole::Callable),
        run_policy: rsi_tools_protocol::ToolRunPolicy::execution(std::time::Duration::from_millis(
            SHELL_TOOL_TIMEOUT_MS,
        )),
        executor: Arc::new(ShellTool { services }),
    })
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct ShellArguments<'a> {
    command: &'a str,
    description: Option<&'a str>,
    foreground_wait_ms: Option<u64>,
    hard_execution_limit_ms: Option<u64>,
    #[serde(default)]
    run_in_background: bool,
}

impl<'a> ShellArguments<'a> {
    fn parse(value: &'a Value) -> Result<Self, String> {
        let args = Self::deserialize(value).map_err(|_| {
            "Provide command as a string. Optional fields are description (string), \
             foreground_wait_ms and hard_execution_limit_ms (integers), and run_in_background (boolean)."
        })?;
        if args.command.is_empty()
            || args.command.len() > MAXIMUM_SHELL_COMMAND_BYTES
            || memchr::memchr(0, args.command.as_bytes()).is_some()
        {
            Err(format!(
                "command must be nonempty, NUL-free UTF-8 within {MAXIMUM_SHELL_COMMAND_BYTES} bytes"
            ))
        } else if args.description.is_some_and(|text| {
            text.trim().is_empty() || rsi_jobs::validate_job_label(text).is_err()
        }) {
            Err(format!(
                "description must be nonempty single-line text within {} bytes",
                rsi_jobs::MAXIMUM_JOB_LABEL_BYTES
            ))
        } else if [args.foreground_wait_ms, args.hard_execution_limit_ms]
            .into_iter()
            .flatten()
            .any(|ms| !(1..=MAXIMUM_SHELL_TIMEOUT_MS).contains(&ms))
        {
            Err(format!(
                "shell deadlines must be within 1..={MAXIMUM_SHELL_TIMEOUT_MS} ms"
            ))
        } else if args.run_in_background && args.foreground_wait_ms.is_some() {
            Err("background shell does not accept foreground_wait_ms".into())
        } else {
            Ok(args)
        }
    }
}

fn job_label(command: &str) -> String {
    let maximum = rsi_jobs::MAXIMUM_JOB_LABEL_BYTES;
    let end = if command.len() > maximum {
        command.floor_char_boundary(maximum - '…'.len_utf8())
    } else {
        command.len()
    };
    let mut label = String::with_capacity(command.len().min(maximum));
    label.extend(
        command[..end]
            .chars()
            .map(|ch| if ch.is_control() { ' ' } else { ch }),
    );
    if end < command.len() {
        label.push('…');
    }
    label
}

#[derive(Debug)]
struct ShellTool {
    services: Arc<ShellServices>,
}

#[async_trait]
impl ToolExecutor for ShellTool {
    async fn prepare(
        &self,
        arguments: &Value,
        execution: &ToolExecution,
    ) -> rsi_tools_protocol::Result<rsi_tools_protocol::ToolPlan> {
        let Ok(arguments) = ShellArguments::parse(arguments) else {
            return Ok(rsi_tools_protocol::ToolPlan::default());
        };
        let session = execution.extension::<rsi_tools_protocol::ToolExecutionSession>();
        let (default_wait, output_bytes) = if let Some(settings) = &self.services.settings {
            let current = settings
                .get()
                .map_err(|error| ToolError::Execution(error.to_string()))?;
            (
                current.value["timeout_ms"]
                    .as_u64()
                    .expect("validated shell timeout"),
                usize::try_from(
                    current.value["output_bytes"]
                        .as_u64()
                        .expect("validated shell output size"),
                )
                .expect("shell output fits usize"),
            )
        } else {
            (DEFAULT_SHELL_TIMEOUT_MS, SHELL_STREAM_CAPTURE_BYTES)
        };
        let foreground_wait_ms = if arguments.run_in_background {
            0
        } else {
            arguments.foreground_wait_ms.unwrap_or(default_wait)
        };
        let hard_execution_limit_ms = if arguments.run_in_background || session.is_some() {
            arguments.hard_execution_limit_ms
        } else {
            Some(
                foreground_wait_ms.min(
                    arguments
                        .hard_execution_limit_ms
                        .unwrap_or(foreground_wait_ms),
                ),
            )
        };
        let limits = rsi_tools_protocol::ProcessLimits {
            foreground_wait_ms,
            hard_execution_limit_ms,
            output_bytes,
        };
        execution
            .prepare_process(
                self.services.kind.name(),
                async {
                    Ok((
                        self.services.program.clone(),
                        self.services.environment.to_vec(),
                    ))
                },
                self.services.kind.arguments(arguments.command),
            )
            .await
            .map(|process| {
                rsi_tools_protocol::ToolPlan::default().with_process(process.with_limits(limits))
            })
    }
    #[allow(clippy::too_many_lines)]
    async fn execute(
        &self,
        arguments: ToolArguments,
        execution: ToolExecution,
    ) -> rsi_tools_protocol::Result<ToolResult> {
        let arguments = match ShellArguments::parse(&arguments) {
            Ok(arguments) => arguments,
            Err(reason) => return error_result("invalid_arguments", reason),
        };
        let session = execution.extension::<rsi_tools_protocol::ToolExecutionSession>();
        let background = execution.extension::<rsi_jobs::BackgroundJobs>();
        let scope = if let Some(owner) = &background {
            match self.services.jobs.acquire_scope(owner.scope.clone()) {
                Ok(scope) => Some(scope),
                Err(error) => return jobs_error_result(&error),
            }
        } else {
            execution.job_scope().cloned()
        };
        if (arguments.run_in_background && scope.is_none())
            || (session.is_some() && background.is_none())
        {
            return error_result(
                "missing_job_scope",
                "shell requires a live Jobs authority for this scope",
            );
        }
        let process = execution.take_prepared_process()?;
        let limits = process
            .limits()
            .expect("prepared shell process carries its limits");
        let output_bytes = limits.output_bytes;
        let capture = self.services.spill.as_ref().map(|store| {
            let scope =
                session.map_or_else(|| store.generation_scope(), |session| session.scope.clone());
            rsi_process::ProcessCapture {
                sink: store.scope(scope),
                inline: Some(|bytes| {
                    bytes.len() <= rsi_jobs::MAXIMUM_JOB_TOOL_STREAM_BYTES
                        && rsi_tools_protocol::is_lossless_tool_text(bytes)
                }),
            }
        });
        let spec = ProcessSpec {
            capture,
            process,
            stdin: Vec::new(),
            stdout_max_bytes: output_bytes,
            stderr_max_bytes: output_bytes,
            termination_grace_ms: SHELL_TERMINATION_GRACE_MS,
        };
        if let Some(scope) = scope {
            let attached = background.is_some() && !arguments.run_in_background;
            let submission = JobSubmission {
                name: job_label(arguments.command),
                producer: self.services.kind.producer().into(),
                origin: execution
                    .extension::<rsi_jobs::JobOrigin>()
                    .map(|origin| origin.as_str().to_owned()),
                request: JobRequest::new(ShellJobRequest(spec)),
                reporting: background.map_or(rsi_jobs::JobReporting::Required, |owner| {
                    rsi_jobs::JobReporting::Notify {
                        foreground: if attached {
                            execution.job_scope().cloned()
                        } else {
                            None
                        },
                        completion: owner.completion.clone(),
                        description: arguments.description.map(str::to_owned),
                    }
                }),
            };
            let id = match self.services.jobs.submit(&scope, submission).await {
                Ok(id) => id,
                Err(error) => return jobs_error_result(&error),
            };
            if arguments.run_in_background {
                return result_with_text(
                    json!({"job_id":id,"status":"running"}),
                    format!("Started background shell job {id}."),
                    false,
                );
            }
            let jobs = &self.services.jobs;
            let scope = execution
                .job_scope()
                .expect("foreground Jobs require an invoking scope");
            let wait = limits.foreground_wait_ms;
            let promotable = attached
                && limits
                    .hard_execution_limit_ms
                    .is_none_or(|hard| hard > wait);
            let read = tokio::select! {
                biased;
                read = jobs.wait(scope, &id, 0, 0) => read,
                () = execution.cancellation.cancelled() => jobs.kill(scope, &id).await,
                () = tokio::time::sleep(Duration::from_millis(wait)), if promotable => {
                    match jobs.promote(scope, &id, &execution.cancellation) {
                        Ok(true) => return result_with_text(
                            json!({"job_id":id,"status":"promoted","foreground_wait_ms":wait}),
                            format!("[still running after {wait}ms; moved to background job {id}]"),
                            false,
                        ),
                        Ok(false) if execution.cancellation.is_cancelled() => jobs.kill(scope,&id).await,
                        Ok(false) => jobs.wait(scope,&id,0,0).await,
                        Err(error) => return jobs_error_result(&error),
                    }
                },
            };
            let read = match read {
                Ok(read) => read,
                Err(error) => return jobs_error_result(&error),
            };
            if read.job.status == JobStatus::OutcomeUnknown {
                return Err(ToolError::OutcomeUnknown);
            }
            if execution.cancellation.is_cancelled() {
                return Err(ToolError::Cancelled);
            }
            let terminal = read.job.terminal.as_ref().ok_or_else(|| {
                ToolError::Execution("foreground shell lacks terminal status".into())
            })?;
            let outcome = ProcessOutcome {
                exit_code: terminal.exit_code,
                signal: terminal.signal,
            };
            let process_read = |read: rsi_jobs::JobOutputRead| ProcessRead {
                bytes: read.bytes,
                oldest_offset: read.oldest_offset,
                next_offset: read.next_offset,
                lossy: read.lossy,
                full_output: read.full_output,
            };
            return foreground_output(
                if terminal.message.as_deref() == Some(super::jobs::HARD_LIMIT) {
                    "timed_out"
                } else {
                    "exited"
                },
                &process_read(read.stdout),
                &process_read(read.stderr),
                &outcome,
            );
        }

        let managed = match ToolProcess::spawn(spec, self.services.process.as_ref()).await {
            Ok(managed) => managed,
            Err(error) => return process_error_result(&error),
        };
        let waiting = managed.clone();
        let sleep = tokio::time::sleep(Duration::from_millis(
            limits
                .hard_execution_limit_ms
                .expect("unscoped shell has a hard deadline"),
        ));
        tokio::pin!(sleep);
        let (status, outcome) = tokio::select! {
            biased;
            outcome = waiting.wait() => ("exited", outcome),
            () = execution.cancellation.cancelled() => {
                managed.terminate();
                if matches!(managed.wait().await, Err(ProcessError::OutcomeUnknown)) {
                    return Err(ToolError::OutcomeUnknown);
                }
                return Err(ToolError::Cancelled);
            }
            () = &mut sleep => {
                managed.terminate();
                ("timed_out", managed.wait().await)
            }
        };
        let outcome = match outcome {
            Ok(outcome) => outcome,
            Err(error) => return process_error_result(&error),
        };
        foreground_result(status, &managed, &outcome)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn command_and_description_borrow_the_invocation_and_the_label_fits_utf8() {
        let value =
            json!({"command":format!("echo\n{}", "界🦀".repeat(100)), "description":"Check sizes"});
        let args = ShellArguments::parse(&value).unwrap();
        assert!(std::ptr::eq(
            args.command,
            value["command"].as_str().unwrap()
        ));
        assert!(std::ptr::eq(
            args.description.unwrap(),
            value["description"].as_str().unwrap()
        ));
        let label = job_label(args.command);
        rsi_jobs::validate_job_label(&label).unwrap();
        assert!(label.starts_with("echo 界🦀"));
        assert!(label.ends_with('…'));
        let exact = "a".repeat(rsi_jobs::MAXIMUM_JOB_LABEL_BYTES);
        assert_eq!(job_label(&exact), exact);
    }
}
