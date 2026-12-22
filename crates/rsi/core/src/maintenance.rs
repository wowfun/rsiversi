//! Exclusive product maintenance with same-volume backups and recoverable intent.

use crate::{LaunchConfiguration, Result, RsiError};
use rsi_files_native_fs::{Directory, EntryKind};
use rsi_host::HostPaths;
use rsi_service_host::{HostOwnerLease, HostStartupLease, ServiceHostPaths};
use serde::Serialize;
use std::{
    collections::BTreeSet,
    io::{Read as _, Write as _},
    path::{Path, PathBuf},
};

const PENDING: &str = "reset.pending.json";
const MAX_JOURNAL: usize = 64 * 1024;
pub use rsi_installation::receipts::ResetSelection;
use rsi_installation::receipts::{HomeKind, ResetEntry as Entry, ResetJournal as Journal};

/// Durable completed reset evidence; backup paths contain the original bytes.
#[derive(Clone, Debug, Serialize)]
pub struct ResetReceipt {
    /// Transaction identity retained in every durable home authority.
    pub transaction: String,
    /// Operations completed, including when resuming after interruption.
    pub selection: ResetSelection,
    /// Existing data archived without interpreting its contents.
    pub backups: Vec<PathBuf>,
}

pub(super) struct Home {
    pub(super) path: PathBuf,
    pub(super) directory: Directory,
    #[cfg(windows)]
    namespace: Option<rsi_files_native_fs::NamespaceLease>,
}
impl Home {
    pub(super) fn open(path: &Path) -> Result<Self> {
        let directory =
            rsi_files_native_fs::create_absolute_directory_no_follow(path).map_err(error)?;
        #[cfg(windows)]
        let directory = {
            drop(directory);
            rsi_files_native_fs::set_private_directory_permissions_no_follow(path).map_err(error)?
        };
        #[cfg(windows)]
        let namespace = directory.pin_namespace().map_err(error)?;
        Ok(Self {
            path: path.to_owned(),
            directory,
            #[cfg(windows)]
            namespace: Some(namespace),
        })
    }

    pub(super) fn observe(path: &Path) -> Result<Self> {
        let directory =
            rsi_files_native_fs::open_absolute_directory_no_follow(path).map_err(error)?;
        Ok(Self {
            path: path.to_owned(),
            directory,
            #[cfg(windows)]
            namespace: None,
        })
    }
    pub(super) fn kind(&self, name: &str) -> Result<Option<EntryKind>> {
        match self.directory.child_kind(Path::new(name)) {
            Ok(kind) => Ok(Some(kind)),
            Err(failure) if failure.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(failure) => Err(error(failure)),
        }
    }

    pub(super) fn read(&self, name: &str) -> Result<Option<Vec<u8>>> {
        match self.kind(name)? {
            None => return Ok(None),
            Some(EntryKind::File) => {}
            _ => return Err(error("maintenance journal is not a regular file")),
        }
        let mut file =
            rsi_files_native_fs::open_relative_file_no_follow(&self.directory, Path::new(name))
                .map_err(error)?;
        if !file.metadata().map_err(error)?.is_file() {
            return Err(error("maintenance journal changed type"));
        }
        let mut bytes = Vec::new();
        (&mut file)
            .take(MAX_JOURNAL as u64 + 1)
            .read_to_end(&mut bytes)
            .map_err(error)?;
        rsi_counters::observe!(Budgets);
        if bytes.len() > MAX_JOURNAL {
            return Err(error("maintenance journal exceeds 64 KiB"));
        }
        Ok(Some(bytes))
    }

    pub(super) fn create(&self, name: &str, bytes: &[u8]) -> Result<()> {
        let mut random = [0_u8; 16];
        getrandom::fill(&mut random).map_err(error)?;
        let staging = format!(".{name}.{}.tmp", hex::encode(random));
        let mut file = rsi_files_native_fs::create_relative_private_file_no_follow(
            &self.directory,
            Path::new(&staging),
        )
        .map_err(error)?;
        file.write_all(bytes).map_err(error)?;
        file.sync_all().map_err(error)?;
        drop(file);
        self.rename(&staging, name, EntryKind::File)
    }

    pub(super) fn rename(&self, source: &str, destination: &str, kind: EntryKind) -> Result<()> {
        #[cfg(windows)]
        {
            // User-edited launch files can inherit an ACL. Admit their existing
            // TokenUser ownership before giving the archive the private policy.
            match kind {
                EntryKind::File => {
                    rsi_files_native_fs::set_relative_private_file_permissions_no_follow(
                        &self.directory,
                        Path::new(source),
                    )
                    .map_err(error)?;
                }
                EntryKind::Directory => {
                    rsi_files_native_fs::set_relative_private_directory_permissions_no_follow(
                        &self.directory,
                        Path::new(source),
                    )
                    .map_err(error)?;
                }
                _ => return Err(error("cannot archive a link or special object")),
            }
            self.namespace
                .as_ref()
                .ok_or_else(|| error("read-only home cannot publish"))?
                .publish_child(Path::new(source), Path::new(destination), kind, false)
                .map_err(|failure| error(format!("archive {source}: {failure}")))?;
        }
        #[cfg(unix)]
        {
            use std::os::fd::AsFd as _;
            let _ = kind;
            rustix::fs::renameat_with(
                self.directory.as_fd(),
                source,
                self.directory.as_fd(),
                destination,
                rustix::fs::RenameFlags::NOREPLACE,
            )
            .map_err(error)?;
        }
        self.directory.sync_all().map_err(error)
    }
}

/// Performs an explicit reset or recovers an interrupted one before product configuration is read.
///
/// Passing no selection performs no I/O mutation when no pending journal exists.
/// Any live Host or startup coordinator prevents maintenance; callers must stop it explicitly.
#[expect(
    clippy::too_many_lines,
    reason = "One lease scope covers recovery and the three reset intents before owned entries move."
)]
pub fn maintain_product_homes(
    paths: &HostPaths,
    selected: Option<ResetSelection>,
) -> Result<Vec<ResetReceipt>> {
    crate::reject_pending_import(paths)?;
    let pending = [paths.config(), paths.data(), paths.state()]
        .into_iter()
        .any(|home| {
            !matches!(std::fs::symlink_metadata(home.join("session-host").join(PENDING)),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound)
        });
    let selected = selected.filter(|selection| selection.config || selection.state);
    if !pending && selected.is_none() {
        return Ok(Vec::new());
    }
    rsi_installation::receipts::validate_home_layout(paths).map_err(error)?;
    let host_paths = ServiceHostPaths::from_host_paths(paths).map_err(error)?;
    let _startup = HostStartupLease::try_acquire(&host_paths).map_err(error)?;
    let _owner = HostOwnerLease::try_acquire(host_paths).map_err(error)?;
    crate::reject_pending_import(paths)?;
    let config = Home::open(paths.config())?;
    let data = Home::open(paths.data())?;
    let state = Home::open(paths.state())?;
    let mut roots = [paths.config(), paths.data(), paths.state()]
        .into_iter()
        .map(|path| {
            std::fs::canonicalize(path)
                .map(rsi_workspace_protocol::canonical_native_path)
                .map_err(error)
        })
        .collect::<Result<Vec<_>>>()?;
    roots.sort();
    roots.dedup();
    let authorities = roots
        .iter()
        .map(|root| Home::open(&root.join("session-host")))
        .collect::<Result<Vec<_>>>()?;
    let mut existing = None;
    for home in &authorities {
        if let Some(bytes) = home.read(PENDING)? {
            if existing.as_ref().is_some_and(|previous| previous != &bytes) {
                return Err(error("home authorities contain different pending resets"));
            }
            existing = Some(bytes);
        }
    }
    let mut receipts = Vec::new();
    let mut recovered = None;
    if let Some(bytes) = existing {
        rsi_counters::observe!(Serialization);
        let journal: Journal = serde_json::from_slice(&bytes).map_err(error)?;
        validate(&journal, paths)?;
        recovered = Some(journal.selection);
        receipts.push(complete(
            &journal,
            &bytes,
            &config,
            &data,
            &state,
            &authorities,
            |_| Ok(()),
        )?);
    }
    if let Some(selection) = selected.filter(|selection| Some(*selection) != recovered) {
        let mut random = [0_u8; 16];
        getrandom::fill(&mut random).map_err(error)?;
        let mut journal = Journal {
            format: 2,
            id: hex::encode(random),
            config: paths.config().to_owned(),
            data: paths.data().to_owned(),
            state: paths.state().to_owned(),
            selection,
            entries: Vec::new(),
        };
        for (kind, home) in [
            (HomeKind::Config, &config),
            (HomeKind::Data, &data),
            (HomeKind::State, &state),
        ] {
            if !kind.selected(selection) {
                continue;
            }
            for name in kind.reset_entries() {
                match home.kind(name)? {
                    None => {}
                    Some(entry_kind @ (EntryKind::File | EntryKind::Directory)) => {
                        journal.entries.push(Entry {
                            home: kind,
                            name: (*name).into(),
                            directory: entry_kind == EntryKind::Directory,
                        });
                    }
                    _ => return Err(error(format!("refusing reset of non-regular entry {name}"))),
                }
            }
        }
        rsi_counters::observe!(Serialization);
        let bytes = serde_json::to_vec(&journal).map_err(error)?;
        receipts.push(complete(
            &journal,
            &bytes,
            &config,
            &data,
            &state,
            &authorities,
            |_| Ok(()),
        )?);
    }
    Ok(receipts)
}

fn validate(journal: &Journal, paths: &HostPaths) -> Result<()> {
    rsi_counters::observe!(Verification);
    if journal.format != 2
        || journal.config != paths.config()
        || journal.data != paths.data()
        || journal.state != paths.state()
        || journal.id.len() != 32
        || !journal
            .id
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        || !(journal.selection.config || journal.selection.state)
        || rsi_counters::observe!(
            Budgets,
            journal.entries.len()
                > HomeKind::Config.reset_entries().len()
                    + HomeKind::Data.reset_entries().len()
                    + HomeKind::State.reset_entries().len()
        )
    {
        return Err(error("pending reset does not describe these homes"));
    }
    let mut seen = BTreeSet::new();
    for entry in &journal.entries {
        let (enabled, names) = (
            entry.home.selected(journal.selection),
            entry.home.reset_entries(),
        );
        if !enabled
            || !names.contains(&entry.name.as_str())
            || !seen.insert((entry.home, &entry.name))
        {
            return Err(error(
                "pending reset contains an unauthorized or repeated entry",
            ));
        }
    }
    Ok(())
}

fn complete(
    journal: &Journal,
    bytes: &[u8],
    config: &Home,
    data: &Home,
    state: &Home,
    authorities: &[Home],
    progress: impl Fn(usize) -> Result<()>,
) -> Result<ResetReceipt> {
    let archive = format!("reset-{}.json", journal.id);
    let committed = format!("reset-{}.complete", journal.id);
    let mut completed = false;
    for home in authorities {
        if let Some(record) = home.read(&committed)? {
            if record != bytes {
                return Err(error("reset completion receipt differs from intent"));
            }
            completed = true;
        }
        if let Some(record) = home.read(&archive)? {
            if record != bytes {
                return Err(error("archived reset intent differs from pending intent"));
            }
        } else if home.read(PENDING)?.is_none() {
            home.create(PENDING, bytes)?;
        }
    }
    let mut backups = Vec::new();
    let mut renames = Vec::new();
    for entry in &journal.entries {
        let home = match entry.home {
            HomeKind::Config => config,
            HomeKind::Data => data,
            HomeKind::State => state,
        };
        let backup = format!(".reset-{}-{}", journal.id, entry.name);
        let expected = if entry.directory {
            EntryKind::Directory
        } else {
            EntryKind::File
        };
        backups.push(home.path.join(&backup));
        let rename = if completed {
            false
        } else {
            match (home.kind(&entry.name)?, home.kind(&backup)?) {
                (Some(kind), None) if kind == expected => true,
                (None, Some(kind)) if kind == expected => false,
                _ => {
                    return Err(error(format!(
                        "ambiguous reset progress for {}; retained journal {}",
                        entry.name, journal.id
                    )));
                }
            }
        };
        renames.push((home, entry, backup, expected, rename));
    }
    for (index, (home, entry, backup, kind, rename)) in renames.into_iter().enumerate() {
        if rename {
            home.rename(&entry.name, &backup, kind)?;
        }
        if !completed {
            progress(index + 1)?;
        }
    }
    for home in authorities {
        if home.read(&committed)?.is_none() {
            home.create(&committed, bytes)?;
        }
    }
    if journal.selection.config && config.kind(crate::LAUNCH_FILE)?.is_none() {
        LaunchConfiguration::initialize(&config.path)?;
    }
    for home in authorities {
        if home.read(&archive)?.is_none() {
            home.rename(PENDING, &archive, EntryKind::File)?;
        }
    }
    for home in authorities {
        home.directory
            .remove_child(Path::new(&committed))
            .map_err(error)?;
        home.directory.sync_all().map_err(error)?;
    }
    Ok(ResetReceipt {
        transaction: journal.id.clone(),
        selection: journal.selection,
        backups,
    })
}

fn error(value: impl std::fmt::Display) -> RsiError {
    RsiError::Boot(format!("product maintenance: {value}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn archived_siblings_do_not_exhaust_exact_maintenance_lookups() {
        let root = tempfile::tempdir_in(rsi_workspace_protocol::canonical_native_path(
            std::env::temp_dir().canonicalize().unwrap(),
        ))
        .unwrap();
        let path = root.path().join("home");
        let home = Home::open(&path).unwrap();
        for index in 0..8193 {
            std::fs::write(path.join(format!(".reset-{index}-settings.json")), b"{}").unwrap();
        }
        assert_eq!(home.kind("missing").unwrap(), None);
        home.create("rsi.toml", b"format = 1").unwrap();
        assert_eq!(home.kind("rsi.toml").unwrap(), Some(EntryKind::File));
    }

    fn paths(root: &Path) -> HostPaths {
        HostPaths::new(
            root.join("config"),
            root.join("data"),
            root.join("state"),
            root.join("cache"),
            root.join("tmp"),
        )
        .unwrap()
    }

    #[test]
    fn both_resets_preserve_credentials_packages_and_unmanaged_inputs() {
        let root = tempfile::tempdir_in(rsi_workspace_protocol::canonical_native_path(
            std::env::temp_dir().canonicalize().unwrap(),
        ))
        .unwrap();
        let paths = paths(root.path());
        for (home, files) in [
            (
                paths.data(),
                vec!["credentials/key", "packages/lock", "media/object"],
            ),
            (
                paths.config(),
                vec!["rsi.toml", "settings.json", "AGENTS.md", "skills/one"],
            ),
            (
                paths.state(),
                vec![
                    "agent/corrupt.sqlite",
                    "base/unit.json",
                    "base.sqlite3",
                    "trust/highwater",
                ],
            ),
        ] {
            rsi_files_native_fs::create_absolute_directory_no_follow(home).unwrap();
            for name in files {
                let path = home.join(name);
                let parent = rsi_files_native_fs::create_absolute_directory_no_follow(
                    path.parent().unwrap(),
                )
                .unwrap();
                let mut file = rsi_files_native_fs::create_relative_private_file_no_follow(
                    &parent,
                    Path::new(path.file_name().unwrap()),
                )
                .unwrap();
                file.write_all(name.as_bytes()).unwrap();
            }
        }
        let receipts = maintain_product_homes(
            &paths,
            Some(ResetSelection {
                config: true,
                state: true,
            }),
        )
        .unwrap();
        assert_eq!(receipts.len(), 1);
        for home in [paths.config(), paths.data(), paths.state()] {
            let authority = home.join("session-host");
            assert!(
                authority
                    .join(format!("reset-{}.json", receipts[0].transaction))
                    .is_file()
            );
            assert!(
                !authority
                    .join(format!("reset-{}.complete", receipts[0].transaction))
                    .exists()
            );
        }
        assert_eq!(receipts[0].backups.len(), 6);
        assert!(
            receipts[0]
                .backups
                .iter()
                .any(|p| p.join("unit.json").is_file())
        );
        assert!(!paths.data().join("media").exists());
        assert!(
            receipts[0]
                .backups
                .iter()
                .any(|p| p.parent() == Some(paths.data()) && p.join("object").is_file())
        );
        assert_eq!(
            std::fs::read_to_string(paths.data().join("credentials/key")).unwrap(),
            "credentials/key"
        );
        assert_eq!(
            std::fs::read_to_string(paths.config().join("AGENTS.md")).unwrap(),
            "AGENTS.md"
        );
        assert!(paths.config().join("skills/one").exists());
        assert!(paths.data().join("packages/lock").exists());
        assert!(paths.state().join("trust/highwater").exists());
        assert!(!paths.state().join("agent").exists());
        assert!(!paths.state().join("base.sqlite3").exists());
        assert!(!paths.state().join("base").exists());
        LaunchConfiguration::load(paths.config(), true).unwrap();
        assert!(maintain_product_homes(&paths, None).unwrap().is_empty());
    }

    #[test]
    fn reset_refuses_active_owner_before_mutating_configuration() {
        let root = tempfile::tempdir_in(rsi_workspace_protocol::canonical_native_path(
            std::env::temp_dir().canonicalize().unwrap(),
        ))
        .unwrap();
        let paths = paths(root.path());
        let _owner =
            HostOwnerLease::try_acquire(ServiceHostPaths::from_host_paths(&paths).unwrap())
                .unwrap();
        std::fs::write(paths.config().join("rsi.toml"), "broken").unwrap();
        assert!(
            maintain_product_homes(
                &paths,
                Some(ResetSelection {
                    config: true,
                    state: true
                })
            )
            .is_err()
        );
        assert_eq!(
            std::fs::read_to_string(paths.config().join("rsi.toml")).unwrap(),
            "broken"
        );
        assert!(!paths.state().join("session-host").join(PENDING).exists());
    }

    #[test]
    #[expect(
        clippy::too_many_lines,
        reason = "One interrupted reset verifies recovery across all three home authorities."
    )]
    fn interrupted_reset_recovers_each_home_without_rearchiving() {
        for stop in 1..=3 {
            let root = tempfile::tempdir_in(rsi_workspace_protocol::canonical_native_path(
                std::env::temp_dir().canonicalize().unwrap(),
            ))
            .unwrap();
            let paths = paths(root.path());
            let config = Home::open(paths.config()).unwrap();
            let data = Home::open(paths.data()).unwrap();
            let state = Home::open(paths.state()).unwrap();
            config.create("settings.json", b"old-settings").unwrap();
            state.create("base.sqlite3", b"old-state").unwrap();
            let media = Home::open(&data.path.join("media")).unwrap();
            media.create("fixture", b"old-media").unwrap();
            drop(media);
            let authorities = [
                Home::open(&paths.config().join("session-host")).unwrap(),
                Home::open(&paths.state().join("session-host")).unwrap(),
                Home::open(&paths.data().join("session-host")).unwrap(),
            ];
            let journal = Journal {
                format: 2,
                id: "a".repeat(32),
                config: paths.config().into(),
                data: paths.data().into(),
                state: paths.state().into(),
                selection: ResetSelection {
                    config: true,
                    state: true,
                },
                entries: vec![
                    Entry {
                        home: HomeKind::Config,
                        name: "settings.json".into(),
                        directory: false,
                    },
                    Entry {
                        home: HomeKind::Data,
                        name: "media".into(),
                        directory: true,
                    },
                    Entry {
                        home: HomeKind::State,
                        name: "base.sqlite3".into(),
                        directory: false,
                    },
                ],
            };
            let bytes = serde_json::to_vec(&journal).unwrap();
            let collision = format!(".reset-{}-base.sqlite3", journal.id);
            state.create(&collision, b"unexpected").unwrap();
            assert!(
                complete(
                    &journal,
                    &bytes,
                    &config,
                    &data,
                    &state,
                    &authorities,
                    |_| Ok(())
                )
                .is_err()
            );
            assert!(
                config.path.join("settings.json").exists(),
                "all participants must be admitted before the first rename"
            );
            state.directory.remove_child(Path::new(&collision)).unwrap();
            assert!(
                complete(
                    &journal,
                    &bytes,
                    &config,
                    &data,
                    &state,
                    &authorities,
                    |step| {
                        for home in &authorities {
                            assert_eq!(
                                home.read(PENDING).unwrap().as_deref(),
                                Some(bytes.as_slice())
                            );
                        }
                        if step == stop {
                            Err(error("injected interruption"))
                        } else {
                            Ok(())
                        }
                    }
                )
                .is_err()
            );
            assert!(!config.path.join("settings.json").exists());
            assert_eq!(state.path.join("base.sqlite3").exists(), stop < 3);
            drop(authorities);
            drop(config);
            drop(data);
            drop(state);
            let receipt = maintain_product_homes(&paths, Some(journal.selection)).unwrap();
            assert_eq!(receipt.len(), 1);
            assert_eq!(receipt[0].transaction, journal.id);
            assert_eq!(
                std::fs::read(&receipt[0].backups[0]).unwrap(),
                b"old-settings"
            );
            assert_eq!(
                std::fs::read(receipt[0].backups[1].join("fixture")).unwrap(),
                b"old-media"
            );
            assert_eq!(std::fs::read(&receipt[0].backups[2]).unwrap(), b"old-state");
        }
    }

    #[test]
    fn journals_cannot_select_external_or_preserved_entries() {
        let root = tempfile::tempdir_in(rsi_workspace_protocol::canonical_native_path(
            std::env::temp_dir().canonicalize().unwrap(),
        ))
        .unwrap();
        let paths = paths(root.path());
        let mut journal = Journal {
            format: 2,
            id: "b".repeat(32),
            config: paths.config().into(),
            data: paths.data().into(),
            state: paths.state().into(),
            selection: ResetSelection {
                config: true,
                state: true,
            },
            entries: Vec::new(),
        };
        for name in ["../outside", "credentials", "packages", "session-host"] {
            journal.entries = vec![Entry {
                home: HomeKind::Config,
                name: name.into(),
                directory: true,
            }];
            assert!(validate(&journal, &paths).is_err());
        }
    }

    #[test]
    fn state_reset_archives_both_deploy_check_and_legacy_automation_and_resumes_interrupted_journal()
     {
        let root = tempfile::tempdir_in(rsi_workspace_protocol::canonical_native_path(
            std::env::temp_dir().canonicalize().unwrap(),
        ))
        .unwrap();
        let home_paths = paths(root.path());
        for rel in [
            "agent/session.sqlite",
            "base/unit.json",
            "base.sqlite3",
            "deploy-check/deploy-check.sqlite3",
            "automation/automation.sqlite3",
            "plugin-receipts/r1.json",
            "trust/keep",
        ] {
            let full = home_paths.state().join(rel);
            std::fs::create_dir_all(full.parent().unwrap()).unwrap();
            std::fs::write(&full, rel.as_bytes()).unwrap();
        }
        let receipts = maintain_product_homes(
            &home_paths,
            Some(ResetSelection {
                config: false,
                state: true,
            }),
        )
        .unwrap();
        assert_eq!(receipts.len(), 1);
        assert_eq!(receipts[0].backups.len(), 5);
        assert!(!home_paths.state().join("deploy-check").exists());
        assert!(!home_paths.state().join("automation").exists());
        assert!(home_paths.state().join("trust/keep").exists());
        assert!(
            receipts[0]
                .backups
                .iter()
                .any(|p| p.join("deploy-check.sqlite3").is_file()),
            "state/deploy-check must be archived"
        );
        assert!(
            receipts[0]
                .backups
                .iter()
                .any(|p| p.join("automation.sqlite3").is_file()),
            "retired state/automation must also be archived on state reset"
        );

        // Verify partial journal containing both ledger dirs resumes cleanly.
        let root2 = tempfile::tempdir_in(rsi_workspace_protocol::canonical_native_path(
            std::env::temp_dir().canonicalize().unwrap(),
        ))
        .unwrap();
        let paths2 = paths(root2.path());
        let config = Home::open(paths2.config()).unwrap();
        let data = Home::open(paths2.data()).unwrap();
        let state = Home::open(paths2.state()).unwrap();
        let dc = Home::open(&state.path.join("deploy-check")).unwrap();
        dc.create("ledger.db", b"dc").unwrap();
        drop(dc);
        let auto = Home::open(&state.path.join("automation")).unwrap();
        auto.create("legacy.db", b"auto").unwrap();
        drop(auto);
        let authorities = [
            Home::open(&paths2.config().join("session-host")).unwrap(),
            Home::open(&paths2.state().join("session-host")).unwrap(),
            Home::open(&paths2.data().join("session-host")).unwrap(),
        ];
        let journal = Journal {
            format: 2,
            id: "c".repeat(32),
            config: paths2.config().into(),
            data: paths2.data().into(),
            state: paths2.state().into(),
            selection: ResetSelection {
                config: false,
                state: true,
            },
            entries: vec![
                Entry {
                    home: HomeKind::State,
                    name: "deploy-check".into(),
                    directory: true,
                },
                Entry {
                    home: HomeKind::State,
                    name: "automation".into(),
                    directory: true,
                },
            ],
        };
        let bytes = serde_json::to_vec(&journal).unwrap();
        assert!(
            complete(
                &journal,
                &bytes,
                &config,
                &data,
                &state,
                &authorities,
                |step| if step == 1 {
                    Err(error("interrupted after deploy-check"))
                } else {
                    Ok(())
                }
            )
            .is_err()
        );
        assert!(!state.path.join("deploy-check").exists());
        assert!(state.path.join("automation").exists());
        drop((authorities, config, data, state));
        let resumed = maintain_product_homes(&paths2, None).unwrap();
        assert_eq!(resumed.len(), 1);
        assert!(!paths2.state().join("automation").exists());
        assert_eq!(
            std::fs::read(resumed[0].backups[1].join("legacy.db")).unwrap(),
            b"auto"
        );
    }
}
