use super::{AgentPresetId, ApplicationProfileId, HostProfileId, OsString, PathBuf, RsiError};
use rsi_application::arguments::utf8;

pub(super) const HELP: &str = "Usage:\n\
  rsi [GLOBAL OPTIONS] [APPLICATION | COMMAND]\n\
  rsi run PROFILE [-- APPLICATION ARGUMENTS]\n\n\
Applications:\n\
  tui             Interactive terminal interface (initial default)\n\
  cli             Inspect, export and maintain Sessions\n\
  headless        Run one task or read a task from stdin\n\
  acp             Serve the Agent Client Protocol over stdio\n\
  web             Open the browser interface; web stop|status controls it\n\
  desktop         Open the Desktop application (Windows/Linux plugin)\n\
  serve           Serve the remote browser/API endpoint\n\
  devices         Register, list and revoke devices\n\
  inspector       Inspect the running Host\n\
\n\
Commands:\n\
  run             Run a named Application Profile (addons: Linux)\n\
  config          Initialize, show or validate configuration\n\
  core            Upgrade the core or recover an upgrade (Windows/Linux)\n\
  import          Import owned data from existing homes\n\
  plugin          Install and manage application packages\n\
  profile         Inspect and manage Application and Host Profiles\n\
  host            Control the local Service Host (Windows/Linux)\n\
  addon           Manage local native addon sources (Unix)\n\
  agent-preset    Inspect and manage Agent presets\n\
  agent-store     Verify or compact an offline Agent Store\n\n\
Global options:\n\
  -h, --help        Show help without initializing homes\n\
  -V, --version     Show the version\n\
  --config-home DIR Select the final configuration directory\n\
  --data-home DIR   Select the final user data directory\n\
  --tmp-home DIR    Select the scratch parent directory\n\
  --state-home DIR  Select the final state directory\n\
  --cache-home DIR  Select the final cache directory\n\
  --watch           Observe declared configuration and source inputs\n\
  --reset-config    Back up and reset configuration; preserve credentials\n\
  --reset-state     Back up and reset state; preserve credentials and packages\n\n\
Place global options before the application or command.\n\
Bare rsi starts the configured default application.\n\n\
Examples:\n\
  rsi tui --help\n\
  rsi core upgrade --help\n\
  rsi run PROFILE --help\n\
  rsi headless \"Explain this project\"\n";
pub(super) const PROFILE_HELP: &str = "Usage:\n\
  rsi profile <application|host> list [--output text|json]\n\
  rsi profile <application|host> show ID [--output text|json]\n\
  rsi profile <application|host> path ID [--output text|json]\n\
  rsi profile <application|host> copy FROM TO [--output text|json]\n\
  rsi profile <application|host> delete ID [--output text|json]\n\
  rsi profile host preview ID [--output text|json]\n\
  rsi profile <application|host> preview-edit ID SOURCE_FILE [--output text|json] (Unix)\n\
  rsi profile <application|host> commit-edit ID SOURCE_FILE REVIEW_DIGEST [--output text|json] (Unix)\n";
pub(super) const HOST_HELP: &str = "Usage:\n\
  rsi host start [--profile HOST]\n\
  rsi host serve [--profile HOST]\n\
  rsi host restart [--profile HOST] [--force]\n\
  rsi host stop [--force]\n\
  rsi host status\n\
  rsi host reload\n\n\
  Reset owned state before startup: rsi --reset-state host start\n";
pub(super) const AGENT_PRESET_HELP: &str = "Usage:\n\
  rsi agent-preset list [--output text|json]\n\
  rsi agent-preset show ID [--output text|json]\n\
  rsi agent-preset path ID [--output text|json]\n\
  rsi agent-preset copy --from SOURCE --id ID [--name NAME] [--output text|json]\n\
  rsi agent-preset delete ID [--output text|json]\n\
  rsi agent-preset default <get|set ID|clear> [--output text|json]\n\n\
Commands:\n\
  list       List the fresh precedence-resolved roster\n\
  show       Show one row and its bounded composition when healthy\n\
  path       Print the winning local preset directory\n\
  copy       Copy a discovered preset into the user root\n\
  delete     Delete a winning user-root preset\n\
  default    Get, set, or clear the user default\n";
pub(super) const AGENT_PRESET_DEFAULT_HELP: &str = "Usage:\n\
  rsi agent-preset default get [--output text|json]\n\
  rsi agent-preset default set ID [--output text|json]\n\
  rsi agent-preset default clear [--output text|json]\n\n\
Commands:\n\
  get      Print the effective default\n\
  set      Store one syntactically valid preset id\n\
  clear    Re-inherit the deployment default\n";
pub(super) const AGENT_STORE_HELP: &str = "Usage:\n\
  rsi agent-store verify|compact [--root ABSOLUTE] [--output text|json]\n\n\
Commands:\n\
  verify    Run an offline full integrity audit without creating a Store\n\
  compact   Vacuum an existing Store exclusively; stop the Host and finish retirements first\n";
pub(super) const BOOT_FAILURE_EXIT_CODE: u8 = 2;

pub(super) enum Parse {
    Core(Vec<OsString>),
    Import(Vec<OsString>),
    WebControl(bool),
    Plugin(Vec<OsString>),
    Config(Vec<OsString>),
    #[cfg(unix)]
    Addon(super::addon_cli::Command),
    #[cfg(not(unix))]
    AddonUnsupported,
    Help(&'static str),
    Version,
    Application(ApplicationInvocation),
    Profile(ProfileCommand),
    #[cfg(any(target_os = "linux", windows))]
    Host(HostCommand),
    #[cfg(not(any(target_os = "linux", windows)))]
    HostUnsupported,
    AgentPreset(AgentPresetCommand),
    AgentPresetDefault(rsi::AgentPresetDefaultOperation, ManagementOutput),
    AgentStore(AgentStoreCommand),
}

#[derive(Clone, Debug)]
pub(super) struct ApplicationInvocation {
    pub(super) profile: ApplicationProfileId,
    pub(super) arguments: Vec<OsString>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum ProfileKind {
    Application,
    Host,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum ProfileOperationKind {
    List,
    Show,
    Path,
    Copy,
    Delete,
    Preview,
    #[cfg(unix)]
    PreviewEdit,
    #[cfg(unix)]
    CommitEdit,
}

#[derive(Clone, Debug)]
pub(super) struct ProfileCommand {
    pub(super) kind: ProfileKind,
    pub(super) operation: ProfileOperationKind,
    pub(super) ids: Vec<String>,
    pub(super) output: ManagementOutput,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum HostOperation {
    #[cfg(feature = "parity-counters")]
    ParityCounters {
        reset: bool,
    },
    Start,
    Serve,
    Restart,
    Stop,
    Status,
    Reload,
}

impl HostOperation {
    pub(super) fn selects_profile(self) -> bool {
        matches!(self, Self::Start | Self::Serve | Self::Restart)
    }
}

#[derive(Clone, Debug)]
#[cfg(any(target_os = "linux", windows))]
pub(super) struct HostCommand {
    pub(super) operation: HostOperation,
    pub(super) profile: HostProfileId,
    pub(super) force: bool,
    pub(super) detached_child: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum ManagementOutput {
    Text,
    Json,
}

#[derive(Clone, Debug)]
pub(super) struct AgentPresetCommand {
    pub(super) operation: AgentPresetOperation,
    pub(super) output: ManagementOutput,
}

#[derive(Clone, Debug)]
pub(super) struct AgentStoreCommand {
    pub(super) compact: bool,
    pub(super) root: Option<PathBuf>,
    pub(super) output: ManagementOutput,
}

#[derive(Clone, Debug)]
pub(super) enum AgentPresetOperation {
    List,
    Show(AgentPresetId),
    Path(AgentPresetId),
    Copy {
        source: AgentPresetId,
        target: AgentPresetId,
        name: Option<String>,
    },
    Delete(AgentPresetId),
}

pub(super) fn parse_agent_store(arguments: impl Iterator<Item = OsString>) -> rsi::Result<Parse> {
    let arguments = arguments.map(utf8).collect::<rsi::Result<Vec<_>>>()?;
    let Some(command) = arguments.first().map(String::as_str) else {
        return Err(agent_store_usage("missing agent-store command"));
    };
    if arguments
        .iter()
        .take_while(|argument| argument.as_str() != "--")
        .any(|argument| matches!(argument.as_str(), "-h" | "--help"))
    {
        return Ok(Parse::Help(AGENT_STORE_HELP));
    }
    if !matches!(command, "verify" | "compact") {
        return Err(agent_store_usage(format!(
            "unknown agent-store command `{command}`"
        )));
    }
    let mut root = None;
    let mut output = ManagementOutput::Text;
    let mut output_set = false;
    let mut index = 1;
    while index < arguments.len() {
        match arguments[index].as_str() {
            "--root" => {
                if root.is_some() {
                    return Err(agent_store_usage("duplicate --root"));
                }
                index += 1;
                let value = arguments
                    .get(index)
                    .ok_or_else(|| agent_store_usage("--root requires a value"))?;
                let path = PathBuf::from(value);
                if !path.is_absolute() {
                    return Err(agent_store_usage("--root must be absolute"));
                }
                root = Some(path);
            }
            "--output" => {
                if output_set {
                    return Err(agent_store_usage("duplicate --output"));
                }
                output_set = true;
                index += 1;
                output = match arguments.get(index).map(String::as_str) {
                    Some("text") => ManagementOutput::Text,
                    Some("json") => ManagementOutput::Json,
                    Some(_) => return Err(agent_store_usage("invalid --output mode")),
                    None => return Err(agent_store_usage("--output requires a value")),
                };
            }
            option if option.starts_with('-') => {
                return Err(agent_store_usage(format!("unknown option `{option}`")));
            }
            positional => {
                return Err(agent_store_usage(format!(
                    "unexpected positional argument `{positional}`"
                )));
            }
        }
        index += 1;
    }
    Ok(Parse::AgentStore(AgentStoreCommand {
        root,
        output,
        compact: command == "compact",
    }))
}

pub(super) fn parse_agent_preset(arguments: impl Iterator<Item = OsString>) -> rsi::Result<Parse> {
    let arguments = arguments.map(utf8).collect::<rsi::Result<Vec<_>>>()?;
    let Some(command) = arguments.first().map(String::as_str) else {
        return Err(agent_preset_usage("missing agent-preset command"));
    };
    if matches!(command, "-h" | "--help") {
        return Ok(Parse::Help(AGENT_PRESET_HELP));
    }
    let remaining = &arguments[1..];
    if remaining
        .iter()
        .take_while(|argument| argument.as_str() != "--")
        .any(|argument| matches!(argument.as_str(), "-h" | "--help"))
    {
        return Ok(Parse::Help(if command == "default" {
            AGENT_PRESET_DEFAULT_HELP
        } else {
            AGENT_PRESET_HELP
        }));
    }
    let parsed = match command {
        "list" => {
            let parsed = management_arguments(remaining, false)?;
            require_positionals(command, &parsed.positionals, 0)?;
            AgentPresetCommand {
                operation: AgentPresetOperation::List,
                output: parsed.output,
            }
        }
        "show" | "path" | "delete" => {
            let parsed = management_arguments(remaining, false)?;
            require_positionals(command, &parsed.positionals, 1)?;
            let id = preset_id(&parsed.positionals[0])?;
            let operation = match command {
                "show" => AgentPresetOperation::Show(id),
                "path" => AgentPresetOperation::Path(id),
                "delete" => AgentPresetOperation::Delete(id),
                _ => unreachable!(),
            };
            AgentPresetCommand {
                operation,
                output: parsed.output,
            }
        }
        "copy" => {
            let parsed = management_arguments(remaining, true)?;
            require_positionals(command, &parsed.positionals, 0)?;
            let source = parsed
                .source
                .as_deref()
                .ok_or_else(|| agent_preset_usage("agent-preset copy requires --from"))?;
            let target = parsed
                .target
                .as_deref()
                .ok_or_else(|| agent_preset_usage("agent-preset copy requires --id"))?;
            AgentPresetCommand {
                operation: AgentPresetOperation::Copy {
                    source: preset_id(source)?,
                    target: preset_id(target)?,
                    name: parsed.name,
                },
                output: parsed.output,
            }
        }
        "default" => return parse_default_command(remaining),
        _ => {
            return Err(agent_preset_usage(format!(
                "unknown agent-preset command `{command}`"
            )));
        }
    };
    Ok(Parse::AgentPreset(parsed))
}

fn parse_default_command(arguments: &[String]) -> rsi::Result<Parse> {
    let Some(command) = arguments.first().map(String::as_str) else {
        return Err(default_usage("missing agent-preset default command"));
    };
    let parsed = management_arguments(&arguments[1..], false)?;
    let operation = match command {
        "get" => {
            require_default_positionals(command, &parsed.positionals, 0)?;
            rsi::AgentPresetDefaultOperation::Get
        }
        "set" => {
            require_default_positionals(command, &parsed.positionals, 1)?;
            rsi::AgentPresetDefaultOperation::Set(preset_id(&parsed.positionals[0])?)
        }
        "clear" => {
            require_default_positionals(command, &parsed.positionals, 0)?;
            rsi::AgentPresetDefaultOperation::Clear
        }
        _ => {
            return Err(default_usage(format!(
                "unknown agent-preset default command `{command}`"
            )));
        }
    };
    Ok(Parse::AgentPresetDefault(operation, parsed.output))
}

#[derive(Debug)]
pub(super) struct ParsedManagementArguments {
    positionals: Vec<String>,
    name: Option<String>,
    source: Option<String>,
    target: Option<String>,
    output: ManagementOutput,
}

pub(super) fn management_arguments(
    arguments: &[String],
    allow_copy: bool,
) -> rsi::Result<ParsedManagementArguments> {
    let mut positionals = Vec::new();
    let mut name = None;
    let mut source = None;
    let mut target = None;
    let mut output = ManagementOutput::Text;
    let mut output_set = false;
    let mut index = 0;
    while index < arguments.len() {
        match arguments[index].as_str() {
            "--output" => {
                if output_set {
                    return Err(agent_preset_usage("duplicate --output"));
                }
                output_set = true;
                index += 1;
                let value = arguments
                    .get(index)
                    .ok_or_else(|| agent_preset_usage("--output requires a value"))?;
                output = match value.as_str() {
                    "text" => ManagementOutput::Text,
                    "json" => ManagementOutput::Json,
                    _ => return Err(agent_preset_usage("invalid --output mode")),
                };
            }
            "--name" if allow_copy => {
                if name.is_some() {
                    return Err(agent_preset_usage("duplicate --name"));
                }
                index += 1;
                name = Some(
                    arguments
                        .get(index)
                        .ok_or_else(|| agent_preset_usage("--name requires a value"))?
                        .clone(),
                );
            }
            "--from" if allow_copy => {
                if source.is_some() {
                    return Err(agent_preset_usage("duplicate --from"));
                }
                index += 1;
                source = Some(
                    arguments
                        .get(index)
                        .ok_or_else(|| agent_preset_usage("--from requires a value"))?
                        .clone(),
                );
            }
            "--id" if allow_copy => {
                if target.is_some() {
                    return Err(agent_preset_usage("duplicate --id"));
                }
                index += 1;
                target = Some(
                    arguments
                        .get(index)
                        .ok_or_else(|| agent_preset_usage("--id requires a value"))?
                        .clone(),
                );
            }
            option if option.starts_with('-') => {
                return Err(agent_preset_usage(format!("unknown option `{option}`")));
            }
            positional => positionals.push(positional.to_owned()),
        }
        index += 1;
    }
    Ok(ParsedManagementArguments {
        positionals,
        name,
        source,
        target,
        output,
    })
}

pub(super) fn require_positionals(
    command: &str,
    values: &[String],
    expected: usize,
) -> rsi::Result<()> {
    if values.len() == expected {
        Ok(())
    } else {
        Err(agent_preset_usage(format!(
            "agent-preset {command} expects {expected} positional argument(s)"
        )))
    }
}

pub(super) fn require_default_positionals(
    command: &str,
    values: &[String],
    expected: usize,
) -> rsi::Result<()> {
    if values.len() == expected {
        Ok(())
    } else {
        Err(default_usage(format!(
            "agent-preset default {command} expects {expected} positional argument(s)"
        )))
    }
}

pub(super) fn preset_id(value: &str) -> rsi::Result<AgentPresetId> {
    AgentPresetId::new(value).map_err(|error| agent_preset_usage(error.to_string()))
}

pub(super) fn parse_profile_command(
    arguments: impl Iterator<Item = OsString>,
) -> rsi::Result<Parse> {
    let arguments = arguments.map(utf8).collect::<rsi::Result<Vec<_>>>()?;
    if arguments
        .iter()
        .take_while(|argument| argument.as_str() != "--")
        .any(|argument| matches!(argument.as_str(), "-h" | "--help"))
    {
        return Ok(Parse::Help(PROFILE_HELP));
    }
    let kind = match arguments.first().map(String::as_str) {
        Some("application") => ProfileKind::Application,
        Some("host") => ProfileKind::Host,
        Some(value) => return Err(profile_usage(format!("unknown Profile kind `{value}`"))),
        None => return Err(profile_usage("missing Profile kind")),
    };
    let operation = match arguments.get(1).map(String::as_str) {
        Some("list") => ProfileOperationKind::List,
        Some("show") => ProfileOperationKind::Show,
        Some("path") => ProfileOperationKind::Path,
        Some("copy") => ProfileOperationKind::Copy,
        Some("delete") => ProfileOperationKind::Delete,
        Some("preview") if kind == ProfileKind::Host => ProfileOperationKind::Preview,
        #[cfg(unix)]
        Some("preview-edit") => ProfileOperationKind::PreviewEdit,
        #[cfg(unix)]
        Some("commit-edit") => ProfileOperationKind::CommitEdit,
        Some(value) => return Err(profile_usage(format!("unknown Profile command `{value}`"))),
        None => return Err(profile_usage("missing Profile command")),
    };
    let mut ids = Vec::new();
    let mut output = ManagementOutput::Text;
    let mut output_set = false;
    let mut index = 2;
    while index < arguments.len() {
        match arguments[index].as_str() {
            "--output" => {
                if output_set {
                    return Err(profile_usage("duplicate --output"));
                }
                output_set = true;
                index += 1;
                output = match arguments.get(index).map(String::as_str) {
                    Some("text") => ManagementOutput::Text,
                    Some("json") => ManagementOutput::Json,
                    Some(_) => return Err(profile_usage("invalid --output mode")),
                    None => return Err(profile_usage("--output requires a value")),
                };
            }
            option if option.starts_with('-') => {
                return Err(profile_usage(format!("unknown option `{option}`")));
            }
            id => ids.push(id.into()),
        }
        index += 1;
    }
    let expected = match operation {
        ProfileOperationKind::List => 0,
        ProfileOperationKind::Show
        | ProfileOperationKind::Path
        | ProfileOperationKind::Delete
        | ProfileOperationKind::Preview => 1,
        ProfileOperationKind::Copy => 2,
        #[cfg(unix)]
        ProfileOperationKind::PreviewEdit => 2,
        #[cfg(unix)]
        ProfileOperationKind::CommitEdit => 3,
    };
    if ids.len() != expected {
        return Err(profile_usage(format!(
            "Profile command expects {expected} identifier(s)"
        )));
    }
    Ok(Parse::Profile(ProfileCommand {
        kind,
        operation,
        ids,
        output,
    }))
}

pub(super) fn parse_host_command(arguments: impl Iterator<Item = OsString>) -> rsi::Result<Parse> {
    let arguments = arguments.map(utf8).collect::<rsi::Result<Vec<_>>>()?;
    if arguments
        .iter()
        .take_while(|argument| argument.as_str() != "--")
        .any(|argument| matches!(argument.as_str(), "-h" | "--help"))
    {
        return Ok(Parse::Help(HOST_HELP));
    }
    let mut index = 1;
    let operation = match arguments.first().map(String::as_str) {
        Some("start") => HostOperation::Start,
        Some("serve") => HostOperation::Serve,
        Some("restart") => HostOperation::Restart,
        Some("stop") => HostOperation::Stop,
        Some("status") => HostOperation::Status,
        Some("reload") => HostOperation::Reload,
        #[cfg(feature = "parity-counters")]
        Some("parity-counters") => {
            let reset = arguments.get(index).is_some_and(|arg| arg == "--reset");
            index += usize::from(reset);
            HostOperation::ParityCounters { reset }
        }
        Some(value) => return Err(host_usage(format!("unknown Host command `{value}`"))),
        None => return Err(host_usage("missing Host command")),
    };
    let mut profile =
        HostProfileId::new("standard").map_err(|error| host_usage(error.to_string()))?;
    let mut profile_set = false;
    let mut force = false;
    let mut detached_child = false;
    while index < arguments.len() {
        match arguments[index].as_str() {
            "--profile" => {
                if profile_set {
                    return Err(host_usage("duplicate --profile"));
                }
                profile_set = true;
                index += 1;
                profile = HostProfileId::new(
                    arguments
                        .get(index)
                        .ok_or_else(|| host_usage("--profile requires a value"))?
                        .clone(),
                )
                .map_err(|error| host_usage(error.to_string()))?;
            }
            "--force" => set_host_flag(&mut force, "--force")?,
            "--detached-child" => set_host_flag(&mut detached_child, "--detached-child")?,
            option => return Err(host_usage(format!("unknown Host option `{option}`"))),
        }
        index += 1;
    }
    if profile_set && !operation.selects_profile() {
        return Err(host_usage("this Host command does not select a Profile"));
    }
    if force && !matches!(operation, HostOperation::Stop | HostOperation::Restart) {
        return Err(host_usage("--force is valid only for stop or restart"));
    }
    if detached_child && operation != HostOperation::Serve {
        return Err(host_usage(
            "--detached-child is valid only for the internal serve child",
        ));
    }
    #[cfg(any(target_os = "linux", windows))]
    {
        Ok(Parse::Host(HostCommand {
            operation,
            profile,
            force,
            detached_child,
        }))
    }
    #[cfg(not(any(target_os = "linux", windows)))]
    {
        let _ = (operation, profile, force, detached_child);
        Ok(Parse::HostUnsupported)
    }
}

fn set_host_flag(flag: &mut bool, name: &str) -> rsi::Result<()> {
    if std::mem::replace(flag, true) {
        return Err(host_usage(format!("duplicate {name}")));
    }
    Ok(())
}

pub(super) const CORE_HELP: &str = "Usage: rsi core upgrade [--local PACKAGE_DIRECTORY] [--allow-capability-drop]\n       rsi core recover\nUpgrade verifies the core package and its declared edition/capabilities before stopping the Host or probing candidate bytes.\nPass --allow-capability-drop to explicitly allow downgrading from a full edition to a slim core edition.\nRecorded installations update core, uninstaller, launcher and installation record together.\nUnrecorded executables retain single-file upgrades. Recovery restores previous artifacts and Host state.\n--local requires a core package directory with package.json, not a bare executable.\n";
pub(super) const IMPORT_HELP: &str = "Usage: rsi [GLOBAL HOMES] import --config-home OLD_CONFIG --data-home OLD_DATA --state-home OLD_STATE [--dry-run]\n       rsi [GLOBAL HOMES] import recover\nStop both Hosts first. Preflight, stage and back up owned data; preserve unrelated files.\n";
pub(super) const PLUGIN_HELP: &str = "Usage: rsi plugin list\n       rsi plugin install NAME [NAME ...]\n       rsi plugin install --local DIR [DIR ...]\n       rsi plugin install --importer PACKAGE/EXPORT --program ABSOLUTE_EXE SPEC...\n       rsi plugin uninstall NAME [NAME ...]\n       rsi plugin gc\nEach local directory contains package.json and its declared files.\n";
const CONFIG_HELP: &str = "Usage: rsi config init|show|validate|paths [--legacy]\nUse global home options to select the configuration and state directories.\n";
pub(super) const RUN_HELP: &str = "Usage: rsi [GLOBAL OPTIONS] run PROFILE [-- APPLICATION ARGUMENTS]\nUse rsi APPLICATION --help for a built-in application's options.\nCustom Profile help does not load or execute the Profile.\n";

fn wants_help(arguments: &[OsString]) -> bool {
    arguments
        .iter()
        .take_while(|arg| *arg != "--")
        .any(|arg| arg == "--help" || arg == "-h")
}

fn command_usage(command: &str, message: &str) -> RsiError {
    let help = match command {
        "config" => CONFIG_HELP,
        "core" => CORE_HELP,
        "import" => IMPORT_HELP,
        "plugin" => PLUGIN_HELP,
        "host" => HOST_HELP,
        "profile" => PROFILE_HELP,
        "agent-store" => AGENT_STORE_HELP,
        "agent-preset" => AGENT_PRESET_HELP,
        "addon" => super::addon_cli::HELP,
        _ => HELP,
    };
    RsiError::Boot(format!("{message}\n{help}"))
}

fn management_help(first: &str, rest: &[OsString]) -> rsi::Result<Option<&'static str>> {
    if matches!(
        first,
        "agent-store" | "agent-preset" | "profile" | "host" | "addon"
    ) && wants_help(rest)
    {
        let token = |index: usize| rest.get(index).and_then(|arg| arg.to_str()).unwrap_or("");
        let help = |value: &str| matches!(value, "--help" | "-h");
        let valid = help(token(0))
            || match first {
                "agent-store" => matches!(token(0), "verify" | "compact"),
                "agent-preset" => {
                    matches!(token(0), "list" | "show" | "path" | "copy" | "delete")
                        || (token(0) == "default"
                            && (help(token(1)) || matches!(token(1), "get" | "set" | "clear")))
                }
                "profile" => {
                    matches!(token(0), "application" | "host")
                        && (help(token(1))
                            || matches!(token(1), "list" | "show" | "path" | "copy" | "delete")
                            || (token(0) == "host" && token(1) == "preview")
                            || (cfg!(unix) && matches!(token(1), "preview-edit" | "commit-edit")))
                }
                "host" => matches!(
                    token(0),
                    "start" | "serve" | "restart" | "stop" | "status" | "reload"
                ),
                "addon" => matches!(
                    token(0),
                    "list"
                        | "install"
                        | "uninstall"
                        | "enable"
                        | "disable"
                        | "build"
                        | "watch"
                        | "refresh"
                ),
                _ => false,
            };
        if !valid {
            return Err(command_usage(
                first,
                &format!("unknown {first} command path"),
            ));
        }
        return Ok(Some(match first {
            "agent-store" => AGENT_STORE_HELP,
            "agent-preset" if token(0) == "default" => AGENT_PRESET_DEFAULT_HELP,
            "agent-preset" => AGENT_PRESET_HELP,
            "profile" => PROFILE_HELP,
            "host" => HOST_HELP,
            "addon" => super::addon_cli::HELP,
            _ => unreachable!(),
        }));
    }
    Ok(None)
}

fn parse_maintenance(first: &str, rest: Vec<OsString>) -> rsi::Result<Parse> {
    let valid_operation = rest
        .first()
        .and_then(|arg| arg.to_str())
        .is_some_and(|operation| {
            matches!(operation, "--help" | "-h")
                || match first {
                    "config" => matches!(operation, "init" | "show" | "validate" | "paths"),
                    "core" => matches!(operation, "upgrade" | "recover"),
                    "import" => matches!(
                        operation,
                        "recover" | "--config-home" | "--data-home" | "--state-home" | "--dry-run"
                    ),
                    "plugin" => matches!(operation, "list" | "install" | "uninstall" | "gc"),
                    _ => false,
                }
        });
    if !valid_operation {
        return Err(command_usage(
            first,
            &format!("unknown or missing {first} command path"),
        ));
    }
    let help_requested = wants_help(&rest);
    let (help, command) = match first {
        "config" => (CONFIG_HELP, Parse::Config(rest)),
        "core" => (CORE_HELP, Parse::Core(rest)),
        "import" => (IMPORT_HELP, Parse::Import(rest)),
        "plugin" => (PLUGIN_HELP, Parse::Plugin(rest)),
        _ => unreachable!("matched command"),
    };
    Ok(if help_requested {
        Parse::Help(help)
    } else {
        command
    })
}

pub(super) fn parse_cli(arguments: impl IntoIterator<Item = OsString>) -> rsi::Result<Parse> {
    let mut arguments = arguments.into_iter();
    let Some(first) = arguments.next() else {
        return Ok(parse_application(
            ApplicationProfileId::new("tui").expect("builtin profile"),
            arguments,
        ));
    };
    let first = utf8(first)?;
    if matches!(first.as_str(), "-h" | "--help") {
        return Ok(Parse::Help(HELP));
    }
    if matches!(first.as_str(), "-V" | "--version") {
        return Ok(Parse::Version);
    }
    let rest: Vec<_> = arguments.collect();
    let mut arguments = rest.into_iter();
    if let Some(help) = management_help(&first, arguments.as_slice())? {
        return Ok(Parse::Help(help));
    }
    if matches!(first.as_str(), "config" | "core" | "import" | "plugin") {
        return parse_maintenance(&first, arguments.collect());
    }
    if first == "web" {
        let rest: Vec<_> = arguments.collect();
        if let Some(operation) = rest.first().and_then(|arg| arg.to_str())
            && matches!(operation, "stop" | "status")
        {
            if wants_help(&rest) {
                return Ok(Parse::Help(rsi_serve::WEB_HELP));
            }
            if rest.len() != 1 {
                return Err(usage("web stop/status take no application arguments"));
            }
            return Ok(Parse::WebControl(operation == "stop"));
        }
        return Ok(parse_application(
            ApplicationProfileId::new("web").expect("builtin"),
            rest.into_iter(),
        ));
    }
    if matches!(
        first.as_str(),
        "tui" | "cli" | "headless" | "acp" | "serve" | "devices" | "inspector" | "desktop"
    ) {
        return Ok(parse_application(
            ApplicationProfileId::new(first).expect("builtin profile"),
            arguments,
        ));
    }
    if first == "run" {
        let profile = arguments
            .next()
            .ok_or_else(|| usage("run requires an Application Profile name"))?;
        if profile == "--help" || profile == "-h" {
            return Ok(Parse::Help(RUN_HELP));
        }
        let profile =
            ApplicationProfileId::new(utf8(profile)?).map_err(|error| usage(error.to_string()))?;
        return Ok(parse_application(profile, arguments));
    }
    if first == "addon" {
        #[cfg(unix)]
        return super::addon_cli::parse(arguments);
        #[cfg(not(unix))]
        return Ok(
            if arguments
                .take_while(|argument| argument != "--")
                .any(|argument| matches!(argument.to_str(), Some("--help" | "-h")))
            {
                Parse::Help(super::addon_cli::HELP)
            } else {
                Parse::AddonUnsupported
            },
        );
    }
    if first == "profile" {
        return parse_profile_command(arguments);
    }
    if first == "host" {
        return parse_host_command(arguments);
    }
    if first == "agent-preset" {
        return parse_agent_preset(arguments);
    }
    if first == "agent-store" {
        return parse_agent_store(arguments);
    }
    Err(usage(format!(
        "unknown command `{first}`; select an Application Profile with rsi run NAME"
    )))
}

fn parse_application(
    profile: ApplicationProfileId,
    arguments: impl Iterator<Item = OsString>,
) -> Parse {
    Parse::Application(ApplicationInvocation {
        profile,
        arguments: arguments.collect(),
    })
}

pub(super) fn usage(message: impl Into<String>) -> RsiError {
    RsiError::Boot(format!("{}\n{HELP}", message.into()))
}

pub(super) fn agent_preset_usage(message: impl Into<String>) -> RsiError {
    RsiError::Boot(format!("{}\n{AGENT_PRESET_HELP}", message.into()))
}

pub(super) fn default_usage(message: impl Into<String>) -> RsiError {
    RsiError::Boot(format!("{}\n{AGENT_PRESET_DEFAULT_HELP}", message.into()))
}

pub(super) fn agent_store_usage(message: impl Into<String>) -> RsiError {
    RsiError::Boot(format!("{}\n{AGENT_STORE_HELP}", message.into()))
}

pub(super) fn profile_usage(message: impl Into<String>) -> RsiError {
    RsiError::Boot(format!("{}\n{PROFILE_HELP}", message.into()))
}

pub(super) fn host_usage(message: impl Into<String>) -> RsiError {
    RsiError::Boot(format!("{}\n{HOST_HELP}", message.into()))
}
