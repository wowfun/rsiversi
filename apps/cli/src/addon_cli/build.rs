use super::{Command, ManagementOutput, Operation, RsiError, boot};
use rsi::{
    NativeAddonBuild, NativeAddonBuildManager, NativeAddonBuildReport, NativeAddonBuildStatus,
    NativeAddonError, NativeAddonReceipt, NativeAddonRecord, NativeAddonStore,
};
use serde_json::{Value, json};
use std::{ffi::OsString, sync::Arc, time::Duration};
use tokio_util::sync::CancellationToken;

const MAXIMUM_REPORT_BYTES: usize = 512 * 1024;

pub(super) async fn run(command: Command) -> u8 {
    match run_until_signal(command).await {
        Ok(code) => code,
        Err(error) => super::report_error(&error),
    }
}

async fn run_until_signal(command: Command) -> rsi::Result<u8> {
    use tokio::signal::unix::{SignalKind, signal};
    let mut interrupt = signal(SignalKind::interrupt()).map_err(boot)?;
    let mut terminate = signal(SignalKind::terminate()).map_err(boot)?;
    let mut hangup = signal(SignalKind::hangup()).map_err(boot)?;
    let stop = CancellationToken::new();
    let work = drive(command, &stop);
    tokio::pin!(work);
    let code = tokio::select! {
        biased;
        _ = interrupt.recv() => 130,
        _ = terminate.recv() => 143,
        _ = hangup.recv() => 129,
        result = &mut work => return result,
    };
    stop.cancel();
    if let Err(error) = work.await {
        super::report_error(&error);
    }
    Ok(code)
}
async fn drive(command: Command, stop: &CancellationToken) -> rsi::Result<u8> {
    let (path, watch) = match command.operation {
        Operation::Build(path) => (path, false),
        Operation::Watch(path) => (path, true),
        _ => unreachable!("build dispatch"),
    };
    let path = std::path::absolute(path).map_err(boot)?;
    let anchor = blocking(move || {
        let build = NativeAddonBuild::open(&path).map_err(boot)?;
        if watch && !build.has_watch_inputs() {
            return Err(RsiError::Boot(
                "watch requires explicit build.watch inputs".into(),
            ));
        }
        build.fingerprint().map_err(boot)?;
        Ok(Arc::new(build))
    })
    .await?;
    if stop.is_cancelled() {
        return Ok(130);
    }
    let paths = super::super::standard_paths()?;
    let root = command
        .root
        .unwrap_or_else(|| paths.config().join("native-addons"));
    let (anchor, store, expected) = blocking(move || {
        let root = rsi_files_native_fs::resolve_absolute_root_alias(&root, true).map_err(boot)?;
        let store = NativeAddonStore::open(root).map_err(boot)?;
        let expected = store.enabled_record(anchor.id()).map_err(boot)?;
        Ok((anchor, Arc::new(store), expected))
    })
    .await?;
    let writer = rsi_terminal::ManagementWriter::new(MAXIMUM_REPORT_BYTES, stop)?;
    let manager = NativeAddonBuildManager::open(paths).await?;
    let result = watch_or_build(
        &manager,
        &writer,
        LoopOptions {
            anchor,
            store,
            expected,
            enable: command.enable,
            watch,
            output: command.output,
        },
        stop,
    )
    .await;
    writer.close().await;
    let outcome = manager.shutdown().await;
    if !outcome.is_clean() {
        return Err(RsiError::Run(format!(
            "native build cleanup failed: {outcome:?}"
        )));
    }
    result
}
async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> rsi::Result<T> + Send + 'static,
) -> rsi::Result<T> {
    tokio::task::spawn_blocking(work)
        .await
        .map_err(|_| RsiError::Run("native build filesystem worker failed".into()))?
}
struct LoopOptions {
    anchor: Arc<NativeAddonBuild>,
    store: Arc<NativeAddonStore>,
    expected: Option<NativeAddonRecord>,
    enable: bool,
    watch: bool,
    output: ManagementOutput,
}

async fn wait_for_change(
    options: &LoopOptions,
    writer: &rsi_terminal::ManagementWriter,
    mut previous: Option<String>,
    stop: &CancellationToken,
) -> rsi::Result<bool> {
    let mut last_error = None;
    loop {
        tokio::select! {
            biased;
            () = stop.cancelled() => return Ok(false),
            () = tokio::time::sleep(Duration::from_secs(1)) => {}
        }
        let anchor = options.anchor.clone();
        let store = options.store.clone();
        let enable = options.enable;
        let (prior, observed, selected) = blocking(move || {
            let observed = anchor
                .watch_fingerprint()
                .map(|input| input.map(|value| previous.as_ref() != Some(&value)));
            let selected = if enable || matches!(observed, Ok(Some(true))) {
                store.enabled_record(anchor.id()).map_err(boot)?
            } else {
                None
            };
            Ok((previous, observed, selected))
        })
        .await?;
        previous = prior;
        if options.enable && selected != options.expected {
            return Err(RsiError::Run(
                "enabled selection changed outside this build; watch stopped".into(),
            ));
        }
        match observed {
            Ok(None) => return Err(boot(NativeAddonError::Conflict)),
            Ok(Some(true)) => return Ok(true),
            Ok(Some(false)) => last_error = None,
            Err(error) => {
                let error = error.to_string();
                if last_error.as_ref() != Some(&error) {
                    notice(writer, options.output, &error).await?;
                    last_error = Some(error);
                }
            }
        }
    }
}

async fn watch_or_build(
    manager: &NativeAddonBuildManager,
    writer: &rsi_terminal::ManagementWriter,
    mut options: LoopOptions,
    stop: &CancellationToken,
) -> rsi::Result<u8> {
    let mut environment: Vec<(OsString, OsString)> =
        rsi::scrub_child_environment(std::env::vars_os());
    loop {
        let env = if options.watch {
            environment.clone()
        } else {
            std::mem::take(&mut environment)
        };
        let previous = match manager
            .service()
            .run(
                options.anchor.clone(),
                options.store.clone(),
                env,
                stop.clone(),
            )
            .await
        {
            Ok(report) => {
                let (enabled, enable_error) = if options.enable
                    && report.status == NativeAddonBuildStatus::Succeeded
                    && !stop.is_cancelled()
                {
                    enable_report(&report, &options.store, &mut options.expected).await?
                } else {
                    (None, None)
                };
                let exit = u8::from(
                    report.status != NativeAddonBuildStatus::Succeeded || enable_error.is_some(),
                );
                writer
                    .write(render(
                        &report,
                        enabled.as_ref(),
                        enable_error.as_deref(),
                        options.output,
                    )?)
                    .await?;
                if !options.watch || enable_error.is_some() {
                    return Ok(exit);
                }
                Some(report.source_fingerprint)
            }
            Err(rsi::NativeAddonBuildError::Source(NativeAddonError::Conflict))
                if options.watch =>
            {
                notice(
                    writer,
                    options.output,
                    "build inputs changed before publication; waiting for current inputs",
                )
                .await?;
                None
            }
            Err(error) => return Err(RsiError::Run(error.to_string())),
        };
        if !wait_for_change(&options, writer, previous, stop).await? {
            return Ok(130);
        }
    }
}
async fn enable_report(
    report: &NativeAddonBuildReport,
    store: &Arc<NativeAddonStore>,
    expected: &mut Option<NativeAddonRecord>,
) -> rsi::Result<(Option<NativeAddonReceipt>, Option<String>)> {
    let record = report
        .installed
        .as_ref()
        .and_then(|receipt| receipt.record.as_ref())
        .ok_or_else(|| RsiError::Run("build did not return an installed record".into()))?
        .clone();
    let before = expected.take();
    let source = store.clone();
    let (result, record) = tokio::task::spawn_blocking(move || {
        (source.enable_exact(&record, before.as_ref()), record)
    })
    .await
    .map_err(|_| RsiError::Run("conditional enable worker failed".into()))?;
    Ok(match result {
        Ok(receipt) => {
            *expected = Some(record);
            (Some(receipt), None)
        }
        Err(error) => (None, Some(error.to_string())),
    })
}
fn receipt(value: &NativeAddonReceipt) -> Value {
    json!({"revision":value.revision.to_string(),"changed":value.changed,"directory_synced":value.directory_synced,"record":value.record})
}
fn render(
    report: &NativeAddonBuildReport,
    enabled: Option<&NativeAddonReceipt>,
    enable_error: Option<&str>,
    output: ManagementOutput,
) -> rsi::Result<Vec<u8>> {
    let mut value = json!({
        "version":1,"kind":"native_addon_build","status":report.status,"source_fingerprint":report.source_fingerprint,
        "exit_code":report.exit_code,"signal":report.signal,"installed":report.installed.as_ref().map(receipt),
        "enabled":enabled.map(receipt),"enable_error":enable_error,
    });
    if matches!(output, ManagementOutput::Json) {
        for (name, tail) in [("stdout", &report.stdout), ("stderr", &report.stderr)] {
            value[name] = json!({
                "bytes_hex":hex::encode(&tail.bytes),
                "oldest_offset":tail.oldest_offset.to_string(),
                "next_offset":tail.next_offset.to_string(),
                "lossy":tail.lossy
            });
        }
    }
    let policy = &report.enforcement;
    value["enforcement"] = json!({
        "requested":policy.requested, "backend":policy.backend,
        "filesystem":policy.filesystem, "scratch":policy.scratch, "network":policy.network
    });
    match output {
        ManagementOutput::Json => {
            rsi_counters::observe!(Serialization, serde_json::to_vec(&value)).map_err(boot)
        }
        ManagementOutput::Text => {
            rsi_counters::observe!(Serialization);
            let mut text = serde_json::to_string_pretty(&value).map_err(boot)?;
            for (name, tail) in [("stdout", &report.stdout), ("stderr", &report.stderr)] {
                if !tail.bytes.is_empty() {
                    use std::fmt::Write as _;
                    write!(
                        text,
                        "\n{name} [{}..{}, lossy={}]:\n{}",
                        tail.oldest_offset,
                        tail.next_offset,
                        tail.lossy,
                        rsi_terminal::terminal_text(&String::from_utf8_lossy(&tail.bytes))
                    )
                    .expect("String writes cannot fail");
                }
            }
            Ok(text.into_bytes())
        }
    }
}
async fn notice(
    writer: &rsi_terminal::ManagementWriter,
    output: ManagementOutput,
    error: &str,
) -> rsi::Result<()> {
    let bytes = match output {
        ManagementOutput::Json => rsi_counters::observe!(
            Serialization,
            serde_json::to_vec(
                &json!({"version":1,"kind":"native_addon_watch_error","error":error}),
            )
        )
        .map_err(boot)?,
        ManagementOutput::Text => {
            format!("watch: {}", rsi_terminal::terminal_text(error)).into_bytes()
        }
    };
    writer.write(bytes).await
}
