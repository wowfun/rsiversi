//! Explicit core replacement; all executable bytes pass ordinary package admission.
use super::{OsString, RsiError, host_cli::start_replacement_host};
use rsi_installation::upgrade::Upgrade as CoreUpgrade;
use rsi_service_host::{HostOwnerMode, HostStartupLease, LifecycleOwner, ServiceHostPaths};
use std::path::PathBuf;

use super::cli::CORE_HELP as HELP;

pub(super) fn ensure_no_pending(detached_child: bool) -> rsi::Result<()> {
    let executable = std::env::current_exe().map_err(error)?;
    let bin = executable
        .parent()
        .ok_or_else(|| error("missing executable parent"))?;
    if CoreUpgrade::has_pending(bin).map_err(error)?
        && !(detached_child
            && rsi_installation::upgrade::is_activation_child(bin).map_err(error)?)
    {
        return Err(error(
            "a core upgrade needs recovery; run rsi core recover with its original config/state homes",
        ));
    }
    Ok(())
}
pub(super) async fn run(arguments: &[OsString]) -> u8 {
    let Some(command) = parse_command(arguments) else {
        return super::report_error(&error(HELP));
    };
    execute(command)
        .await
        .map_or_else(|failure| super::report_error(&failure), |()| 0)
}
fn parse_command(arguments: &[OsString]) -> Option<Command> {
    match arguments.first().and_then(|arg| arg.to_str()) {
        Some("recover") if arguments.len() == 1 => Some(Command::Recover),
        Some("upgrade") => {
            let mut local = None;
            let mut allow_capability_drop = false;
            let mut index = 1;
            while index < arguments.len() {
                let arg = &arguments[index];
                if arg == "--local" && local.is_none() && index + 1 < arguments.len() {
                    local = Some(PathBuf::from(&arguments[index + 1]));
                    index += 2;
                } else if arg == "--allow-capability-drop" && !allow_capability_drop {
                    allow_capability_drop = true;
                    index += 1;
                } else {
                    return None;
                }
            }
            Some(Command::Upgrade {
                local,
                allow_capability_drop,
            })
        }
        _ => None,
    }
}
enum Command {
    Upgrade {
        local: Option<PathBuf>,
        allow_capability_drop: bool,
    },
    Recover,
}
fn check_upgrade_capabilities(
    current_edition: rsi::BuildEdition,
    current_capabilities: &[&str],
    candidate: &rsi_packages::Manifest,
    allow_capability_drop: bool,
) -> std::result::Result<(), String> {
    if allow_capability_drop || current_capabilities.is_empty() {
        return Ok(());
    }
    let candidate_caps: &[String] = match (&candidate.edition, &candidate.capabilities) {
        (Some(_), Some(capabilities)) => capabilities.as_slice(),
        _ => &[],
    };
    let dropped: Vec<&str> = current_capabilities
        .iter()
        .copied()
        .filter(|cap| !candidate_caps.iter().any(|c| c == cap))
        .collect();
    if dropped.is_empty() {
        return Ok(());
    }
    let candidate_edition = candidate
        .edition
        .map_or("unspecified", rsi_packages::CoreEdition::as_str);
    Err(format!(
        "refusing core upgrade from `{}` to `{}` before stopping Host or executing candidate: would drop compiled capabilities [{}]. Rebuild or install a full package (`node apps/devtools/build.mjs core <output> --edition full` then `rsi core upgrade --local <output>`), or re-run with `--allow-capability-drop` to explicitly confirm downgrading.",
        current_edition.as_str(),
        candidate_edition,
        dropped.join(", "),
    ))
}
async fn execute(command: Command) -> rsi::Result<()> {
    super::launch::maintain()?;
    let paths = super::launch::paths()?;
    let executable = std::env::current_exe().map_err(error)?;
    let package = if let Command::Upgrade {
        local,
        allow_capability_drop,
    } = &command
    {
        ensure_no_pending(false)?;
        let allow = *allow_capability_drop;
        let package = super::plugin_cli::install_core(local.as_deref(), move |manifest| {
            check_upgrade_capabilities(
                rsi::BuildEdition::CURRENT,
                rsi::COMPILED_CAPABILITIES,
                manifest,
                allow,
            )
            .map_err(|detail| format!("core: {detail}"))
        })
        .await?;
        Some(package)
    } else {
        None
    };
    let host = ServiceHostPaths::from_host_paths(&paths).map_err(error)?;
    let startup = HostStartupLease::try_acquire(&host).map_err(error)?;
    if matches!(command, Command::Recover) {
        let transaction = CoreUpgrade::recover(
            executable
                .parent()
                .ok_or_else(|| error("missing installation directory"))?,
            &paths,
        )
        .map_err(error)?;
        restore(transaction, &paths, &host, &startup).await?;
        return Ok(());
    }
    let package = package.expect("upgrade acquired a package");
    let candidate = package
        .export("core", rsi_packages::ExportKind::Executable)
        .map_err(error)?;
    let export = &package.manifest().exports["core"];
    let digest = &package
        .manifest()
        .files
        .iter()
        .find(|file| file.path == export.path)
        .ok_or_else(|| error("core export is not a declared file"))?
        .digest;
    let previous = active(&host)?;
    for home in [paths.config(), paths.state()] {
        rsi_files_native_fs::create_absolute_directory_no_follow(home).map_err(error)?;
    }
    let transaction = CoreUpgrade::prepare(
        &executable,
        &candidate,
        digest,
        &paths,
        previous.is_some(),
        &package,
    )
    .map_err(error)?;
    if let Err(failure) = transaction.probe_candidates().await.map_err(error) {
        transaction.finish(false).map_err(error)?;
        return Err(failure);
    }
    if let Some(owner) = previous
        && let Err(failure) = super::host_cli::stop_observed(owner, false, true).await
    {
        transaction.finish(false).map_err(error)?;
        return Err(failure);
    }
    let result = async {
        transaction.promote().map_err(error)?;
        start_replacement_host(&transaction.executable(), &paths, &startup).await
    }
    .await;
    if let Err(failure) = result {
        return match restore(transaction, &paths, &host, &startup).await {
            Ok(()) => Err(error(format!(
                "new core activation failed; previous installation restored: {failure}"
            ))),
            Err(recovery) => Err(error(format!(
                "new core activation failed: {failure}; recovery remains pending: {recovery}"
            ))),
        };
    }
    let digest = transaction.candidate_digest().to_owned();
    let receipt = transaction.finish(true).map_err(error)?;
    println!(
        "{}",
        serde_json::json!({"event":"core_upgraded","sha256":digest,"receipt":receipt})
    );
    Ok(())
}
fn active(host: &ServiceHostPaths) -> rsi::Result<Option<LifecycleOwner>> {
    match host.read_lifecycle_owner().map_err(error)? {
        Some(owner) if owner.is_current().map_err(error)? => {
            let mode = match &owner {
                LifecycleOwner::Compatible(metadata) => metadata.mode,
                LifecycleOwner::LifecycleOnly(identity) => identity.mode,
            };
            if mode != HostOwnerMode::Daemon {
                return Err(error(
                    "close the embedded Host owner before core maintenance",
                ));
            }
            Ok(Some(owner))
        }
        _ => Ok(None),
    }
}
async fn restore(
    transaction: CoreUpgrade,
    paths: &rsi_host::HostPaths,
    host: &ServiceHostPaths,
    startup: &HostStartupLease,
) -> rsi::Result<()> {
    if let Some(owner) = active(host)? {
        super::host_cli::stop_observed(owner, false, true).await?;
    }
    transaction.rollback().map_err(error)?;
    if transaction.was_running() {
        start_replacement_host(&transaction.executable(), paths, startup).await?;
    }
    let receipt = transaction.finish(false).map_err(error)?;
    println!(
        "{}",
        serde_json::json!({"event":"core_recovered","receipt":receipt})
    );
    Ok(())
}
fn error(value: impl std::fmt::Display) -> RsiError {
    RsiError::Boot(format!("core: {value}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use rsi_packages::{CoreEdition, Export, ExportKind, FileRecord, Manifest};
    use std::collections::BTreeMap;

    fn core_manifest(edition: Option<CoreEdition>, capabilities: Option<Vec<&str>>) -> Manifest {
        Manifest {
            format: 2,
            name: "core".into(),
            version: "1".into(),
            target: "linux-x86_64".into(),
            edition,
            capabilities: capabilities.map(|caps| caps.into_iter().map(str::to_owned).collect()),
            dependencies: vec![],
            files: vec![FileRecord {
                path: "rsi".into(),
                bytes: 4,
                digest: "a".repeat(64),
                executable: true,
            }],
            exports: BTreeMap::from([(
                "core".into(),
                Export {
                    kind: ExportKind::Executable,
                    path: "rsi".into(),
                    index_digest: None,
                },
            )]),
            requires: vec![],
        }
    }

    #[test]
    fn full_edition_refuses_upgrade_to_slim_core_or_unspecified_manifest_until_confirmed() {
        let full_caps = &[
            "browser",
            "deploy-check",
            "extension-agent",
            "lsp",
            "program",
            "ssh",
        ];
        let slim = core_manifest(Some(CoreEdition::Core), Some(vec!["program"]));
        let refused = check_upgrade_capabilities(rsi::BuildEdition::Full, full_caps, &slim, false)
            .unwrap_err();
        assert!(
            refused.contains("before stopping Host or executing candidate"),
            "{refused}"
        );
        assert!(
            refused.contains("browser, deploy-check, extension-agent, lsp, ssh"),
            "{refused}"
        );
        assert!(refused.contains("--edition full"), "{refused}");
        assert!(refused.contains("--allow-capability-drop"), "{refused}");

        let legacy = core_manifest(None, None);
        let legacy_refused =
            check_upgrade_capabilities(rsi::BuildEdition::Full, full_caps, &legacy, false)
                .unwrap_err();
        assert!(legacy_refused.contains("unspecified"), "{legacy_refused}");

        assert!(
            check_upgrade_capabilities(rsi::BuildEdition::Full, full_caps, &slim, true).is_ok()
        );

        let full = core_manifest(Some(CoreEdition::Full), Some(full_caps.to_vec()));
        assert!(
            check_upgrade_capabilities(rsi::BuildEdition::Full, full_caps, &full, false).is_ok()
        );
        for candidate in [&slim, &full] {
            assert!(
                check_upgrade_capabilities(rsi::BuildEdition::Core, &["program"], candidate, false)
                    .is_ok()
            );
        }
        let error =
            check_upgrade_capabilities(rsi::BuildEdition::Core, &["program"], &legacy, false)
                .unwrap_err();
        assert!(error.contains("[program]"), "{error}");
    }

    #[test]
    fn upgrade_command_parser_accepts_allow_capability_drop_in_either_order() {
        let parsed = parse_command(&[
            OsString::from("upgrade"),
            OsString::from("--local"),
            OsString::from("/tmp/core"),
            OsString::from("--allow-capability-drop"),
        ])
        .unwrap();
        assert!(matches!(
            parsed,
            Command::Upgrade {
                local: Some(_),
                allow_capability_drop: true
            }
        ));
        assert!(
            parse_command(&[
                OsString::from("upgrade"),
                OsString::from("--allow-capability-drop"),
                OsString::from("--allow-capability-drop"),
            ])
            .is_none()
        );
    }
}
