#[cfg(any(target_os = "linux", windows))]
use rsi::StandardCodingTools;
#[cfg(any(target_os = "linux", windows))]
use rsi::StandardServiceDaemon;
#[cfg(any(target_os = "linux", windows))]
use rsi::probe_service_host;
use rsi::{
    AgentPresetManager, AgentPresetSource, AgentPresetTrust, ApplicationProfileId, HostProfileId,
    ProfileCatalog, ProfileSource, RsiError, StandardComposition, capture_standard_environment,
    maybe_run_apply_patch_helper,
};
use rsi_agent_presets::{AgentPresetHealth, AgentPresetId, AgentPresetRow};
use rsi_agent_store_sqlite::SqliteStore;
#[cfg(any(target_os = "linux", windows))]
use rsi_service_host::{
    HostOwnerMode, ServiceHostDiagnostics, ServiceHostDiagnosticsSnapshot, ServiceHostPaths,
    owner_process_is_current,
};
use serde::Serialize;
use std::collections::BTreeMap;
use std::ffi::OsString;
use std::io::Write;
use std::path::PathBuf;
use std::process::ExitCode;
#[cfg(any(target_os = "linux", windows))]
use std::process::Stdio;
#[cfg(any(target_os = "linux", windows))]
use std::time::Duration;
#[cfg(any(target_os = "linux", windows))]
use tokio::task::JoinHandle;
#[cfg(any(target_os = "linux", windows))]
use tokio_util::sync::CancellationToken;

#[cfg(any(target_os = "linux", windows))]
const FORCE_HOST_STOP_TIMEOUT: Duration = Duration::from_secs(5);
#[cfg(any(target_os = "linux", windows))]
const HOST_DIAGNOSTICS_INTERVAL: Duration = Duration::from_secs(5);
#[cfg(any(target_os = "linux", windows))]
const DAEMON_READINESS_TIMEOUT: Duration = rsi::PRODUCT_TRANSITION_TIMEOUT;

#[cfg(any(target_os = "linux", windows))]
fn daemon_readiness_timeout_error() -> RsiError {
    RsiError::Boot(format!(
        "daemon readiness probe exceeded {} seconds",
        DAEMON_READINESS_TIMEOUT.as_secs()
    ))
}

#[cfg(any(target_os = "linux", windows))]
fn standard_coding_tools() -> rsi::Result<Option<StandardCodingTools>> {
    StandardCodingTools::new(
        rsi::capture_standard_shell()?,
        std::env::current_exe().map_err(boot)?,
        std::env::vars_os().collect(),
        rsi::capture_standard_git(),
    )
    .map(Some)
}

mod addon_cli;
mod application;
mod cli;
#[cfg(any(target_os = "linux", windows))]
mod core_cli;
#[cfg(any(target_os = "linux", windows))]
mod host_cli;
#[cfg(any(target_os = "linux", windows))]
mod host_runtime;
mod import_cli;
mod launch;
mod management;
mod plugin_cli;
#[cfg(any(target_os = "linux", windows))]
mod source_build;
use launch::paths as standard_paths;

use application::{report_error, run_application};
use cli::{
    AgentPresetCommand, AgentPresetOperation, AgentStoreCommand, ApplicationInvocation,
    BOOT_FAILURE_EXIT_CODE, ManagementOutput, Parse, ProfileCommand, ProfileKind,
    ProfileOperationKind,
};
#[cfg(any(target_os = "linux", windows))]
use cli::{HostCommand, HostOperation};
#[cfg(any(target_os = "linux", windows))]
use host_cli::run_host;
use management::{run_agent_preset, run_agent_store, run_profile};

fn boot(error: impl std::fmt::Display) -> RsiError {
    RsiError::Boot(error.to_string())
}

#[used]
static CORE_ARTIFACT_METADATA: &[u8] = rsi::CORE_ARTIFACT_METADATA_RECORD.as_bytes();

fn main() -> ExitCode {
    #[cfg(target_os = "linux")]
    {
        // SAFETY: `mallopt` bounds glibc arena fan-out before any worker thread
        // is spawned so startup and request allocations avoid per-core arena bloat
        // without serializing concurrent workers onto a single arena mutex.
        #[allow(unsafe_code)]
        unsafe {
            let _ = libc::mallopt(libc::M_ARENA_MAX, 2);
        }
    }
    let _ = std::hint::black_box(CORE_ARTIFACT_METADATA);
    let arguments: Vec<_> = std::env::args_os().skip(1).collect();
    if matches!(arguments.as_slice(), [marker] if marker == "--installation-protocol") {
        println!("{}", rsi_installation::PROTOCOL);
        return ExitCode::SUCCESS;
    }
    let _generation = match rsi_build_info::GenerationLease::current() {
        Ok(lease) => lease,
        Err(error) => {
            eprintln!("cannot pin application generation: {error}");
            return ExitCode::from(2);
        }
    };
    #[cfg(windows)]
    if let Some(exit) = source_build::run_batch_helper(&arguments) {
        return ExitCode::from(exit);
    }
    if let Some(exit) = maybe_run_apply_patch_helper(&arguments) {
        return ExitCode::from(exit);
    }
    ExitCode::from(run_main(arguments))
}

fn run_async(command: impl Future<Output = u8>) -> u8 {
    let runtime = match build_runtime() {
        Ok(runtime) => runtime,
        Err(error) => {
            eprintln!("failed to construct Tokio runtime: {error}");
            return BOOT_FAILURE_EXIT_CODE;
        }
    };
    // Share Tokio's entry code across command futures without boxing them.
    let command: std::pin::Pin<&mut dyn Future<Output = u8>> = std::pin::pin!(command);
    let exit = runtime.block_on(command);
    #[cfg(target_os = "linux")]
    host_runtime::startup_memory::cancel();
    exit
}

fn run_after_maintenance(command: impl Future<Output = u8>) -> u8 {
    run_async(async {
        if let Err(error) = launch::maintain() {
            return report_error(&error);
        }
        command.await
    })
}

fn build_runtime() -> std::io::Result<tokio::runtime::Runtime> {
    let mut builder = tokio::runtime::Builder::new_multi_thread();
    #[cfg(not(debug_assertions))]
    builder.thread_stack_size(512 * 1024);
    builder
        .max_blocking_threads(4)
        .thread_keep_alive(std::time::Duration::from_millis(500));
    #[cfg(target_os = "linux")]
    builder.on_thread_stop(host_runtime::startup_memory::on_thread_stop);
    if std::env::var_os("TOKIO_WORKER_THREADS").is_none() {
        let workers = std::thread::available_parallelism().map_or(1, |count| count.get().min(2));
        builder.worker_threads(workers);
    }
    builder.enable_all().build()
}

fn run_main(arguments: Vec<OsString>) -> u8 {
    let (options, arguments) = match launch::parse(arguments) {
        Ok(parsed) => parsed,
        Err(error) => return report_error(&error),
    };
    let parsed = match cli::parse_cli(arguments) {
        Ok(parsed) => parsed,
        Err(error) => return report_error(&error),
    };
    if let Err(error) = launch::validate_command(&options, &parsed) {
        return report_error(&error);
    }
    if let Parse::Application(invocation) = &parsed
        && application::print_help(invocation)
    {
        return 0;
    }
    if matches!(parsed, Parse::Help(_) | Parse::Version) {
        return run_command(parsed);
    }
    #[cfg(any(target_os = "linux", windows))]
    if let Err(error) = match &parsed {
        Parse::Core(_)
        | Parse::Host(HostCommand {
            operation: HostOperation::Stop | HostOperation::Status,
            ..
        }) => Ok(()),
        Parse::Host(HostCommand {
            operation: HostOperation::Serve,
            detached_child,
            ..
        }) => core_cli::ensure_no_pending(*detached_child),
        _ => core_cli::ensure_no_pending(false),
    } {
        return report_error(&error);
    }
    if let Err(error) = launch::initialize(options) {
        return report_error(&error);
    }
    if let Err(error) = rsi_service_host::set_installation_origin_resolver(|| {
        match rsi_installation::origin::current() {
            Ok(origin) => origin,
            Err(error) => {
                eprintln!("Installation provenance unavailable: {error}");
                None
            }
        }
    }) {
        return report_error(&boot(error));
    }
    run_command(parsed)
}

fn run_command(parsed: Parse) -> u8 {
    match parsed {
        Parse::Help(help) => {
            print!("{help}");
            0
        }
        Parse::Version => {
            let suffix = if cfg!(feature = "parity-counters") { "+parity-counters" } else { "" };
            println!("rsi {}{suffix}", env!("CARGO_PKG_VERSION"));
            0
        }
        Parse::DefaultApplication => run_async(run_application(None)),
        Parse::Application(command) => run_async(run_application(Some(command))),
        Parse::Config(arguments) => launch::run_config(&arguments),
        Parse::Import(arguments) => import_cli::run(&arguments),
        #[cfg(any(target_os = "linux", windows))]
        Parse::Core(arguments) => run_async(core_cli::run(&arguments)),
        #[cfg(not(any(target_os = "linux", windows)))]
        Parse::Core(arguments) => {
            drop(arguments);
            report_error(&RsiError::Boot("core maintenance requires Windows or Linux".into()))
        },
        Parse::Plugin(arguments) => run_async(plugin_cli::run(&arguments)),
        Parse::WebControl(stop) => run_async(application::web_control(stop)),
        Parse::Profile(command) => run_after_maintenance(run_profile(&command)),
        #[cfg(any(target_os = "linux", windows))]
        Parse::Host(command) => run_async(run_host(command)),
        #[cfg(not(any(target_os = "linux", windows)))]
        Parse::HostUnsupported => report_error(&RsiError::Boot(
            "Service Host daemon mode requires Linux process-generation fencing; named applications use embedded mode on this platform".into(),
        )),
        Parse::AgentPreset(command) => run_after_maintenance(run_agent_preset(command)),
        Parse::AgentPresetDefault(operation, output) => run_after_maintenance(async {
            match management::run_preset_default(operation, output).await {
                Ok(()) => 0,
                Err(error) => report_error(&error),
            }
        }),
        Parse::AgentStore(command) => run_after_maintenance(run_agent_store(command)),
        #[cfg(unix)]
        Parse::Addon(command) => run_after_maintenance(addon_cli::run(command)),
        #[cfg(not(unix))]
        Parse::AddonUnsupported => report_error(&RsiError::Boot("native addon source management requires Unix".into())),
    }
}

#[cfg(any(target_os = "linux", windows))]
async fn prepare_standard_composition(
    parent: Option<&rsi_meta::Context>,
    paths: rsi_host::HostPaths,
) -> rsi::Result<(StandardComposition, AgentPresetManager)> {
    let environment = capture_standard_environment()?;
    #[cfg(any(target_os = "linux", windows))]
    let coding_tools = standard_coding_tools()?;
    #[cfg(not(any(target_os = "linux", windows)))]
    let coding_tools = None;
    let listener_addons = rsi_serve::service_addons(paths.clone())?;
    let composition = StandardComposition::new(
        paths,
        environment,
        coding_tools,
        rsi_app_catalog::metadata(),
    )
    .with_standard_personal_directories()?
    .with_watch_policy(rsi_meta_profile::SourceWatchPolicy::leased())
    .with_addons(listener_addons);
    let presets = if let Some(parent) = parent {
        AgentPresetManager::open_standard_in(parent, &composition).await?
    } else {
        AgentPresetManager::open_standard(&composition).await?
    };
    let composition = composition.with_agent_presets(&presets)?;
    Ok((composition, presets))
}

#[cfg(test)]
mod tests;
