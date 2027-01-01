use super::cli::IMPORT_HELP as HELP;
use super::{OsString, PathBuf, RsiError};

pub(super) enum Command {
    Recover,
    Copy {
        config: PathBuf,
        data: PathBuf,
        state: PathBuf,
        dry_run: bool,
    },
}

pub(super) fn parse(arguments: Vec<OsString>) -> rsi::Result<Command> {
    if matches!(arguments.as_slice(), [command] if command == "recover") {
        return Ok(Command::Recover);
    }
    let mut config = None;
    let mut state = None;
    let mut data = None;
    let mut dry_run = false;
    let mut args = arguments.into_iter();
    while let Some(arg) = args.next() {
        let slot = match arg.to_str() {
            Some("--config-home") => &mut config,
            Some("--state-home") => &mut state,
            Some("--data-home") => &mut data,
            Some("--dry-run") if !dry_run => {
                dry_run = true;
                continue;
            }
            _ => return Err(error(HELP)),
        };
        if slot.is_some() {
            return Err(error("duplicate import home"));
        }
        let path = args
            .next()
            .filter(|path| !path.is_empty() && !path.as_encoded_bytes().starts_with(b"--"))
            .ok_or_else(|| error("source home requires a path"))?;
        *slot = Some(path.into());
    }
    Ok(Command::Copy {
        config: config.ok_or_else(|| error(HELP))?,
        state: state.ok_or_else(|| error(HELP))?,
        data: data.ok_or_else(|| error(HELP))?,
        dry_run,
    })
}

pub(super) fn run(command: Command) -> u8 {
    match execute(command) {
        Ok(receipt) => {
            println!(
                "{}",
                rsi_counters::observe!(Serialization, serde_json::to_string_pretty(&receipt))
                    .expect("serializable receipt")
            );
            0
        }
        Err(error) => super::report_error(&error),
    }
}

fn execute(command: Command) -> rsi::Result<rsi::ImportReceipt> {
    let startup = super::launch::current()?;
    let Command::Copy {
        config,
        data,
        state,
        dry_run,
    } = command
    else {
        return rsi::recover_product_import(&startup.paths);
    };
    let cwd = std::env::current_dir().map_err(error)?;
    let state = rsi::normalize_launch_path(&state, &cwd)?;
    let cache = state.join("unused-import-cache");
    let temporary = state.join("unused-import-tmp");
    let source = rsi_host::HostPaths::new(
        rsi::normalize_launch_path(&config, &cwd)?,
        rsi::normalize_launch_path(&data, &cwd)?,
        state,
        cache,
        temporary,
    )
    .map_err(error)?;
    rsi::import_product_homes(&startup.paths, &source, dry_run)
}

fn error(value: impl std::fmt::Display) -> RsiError {
    RsiError::Boot(format!("import: {value}"))
}
