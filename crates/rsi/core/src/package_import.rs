use rsi_host::{HostBuilder, HostPaths, Profile, ProfileEntry};
use rsi_meta::UpdateMode;
use rsi_packages::{InstallSource, Manifest, PackageStore, Provenance, Resolution};
use serde::Deserialize;
use serde_json::json;
use std::{
    collections::{BTreeMap, BTreeSet},
    io::Read as _,
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};
use tokio_util::sync::CancellationToken;

/// Admitted importer selection and ordered package specifications.
#[derive(Debug)]
pub struct PackageImport {
    package: String,
    export: String,
    program: PathBuf,
    specifications: Vec<String>,
    /// Configured profiles can pin the importer to an exact generation.
    pub digest: Option<String>,
    /// Optional configuration interpreted by the selected importer.
    pub options: Option<serde_json::Value>,
}
impl PackageImport {
    /// Admit the invocation without accessing homes or the package store.
    pub fn new(
        package: &str,
        export: &str,
        program: PathBuf,
        specifications: Vec<String>,
    ) -> crate::Result<Self> {
        rsi_packages::validate_identifier(package).map_err(error)?;
        rsi_packages::validate_identifier(export).map_err(error)?;
        if !program.is_absolute() {
            return Err(error("importer program must be absolute"));
        }
        if !(1..=128).contains(&specifications.len()) {
            return Err(error("import specification capacity"));
        }
        let mut bytes = 0;
        for spec in &specifications {
            bytes += spec.len();
            if bytes > 64 * 1024 {
                return Err(error("import specification capacity"));
            }
            if spec.is_empty() || spec.contains('\0') {
                return Err(error("invalid import specification"));
            }
        }
        Ok(Self {
            package: package.into(),
            export: export.into(),
            program,
            specifications,
            digest: None,
            options: None,
        })
    }
}

/// Published resolution and names produced by this importer operation.
#[derive(Debug)]
pub struct PackageAdmission {
    /// Complete atomic package resolution.
    pub resolution: Resolution,
    /// Admitted packages from the importer, in staging order.
    pub names: Vec<String>,
}
fn error(value: impl std::fmt::Display) -> crate::RsiError {
    crate::RsiError::Boot(format!("plugin: {value}"))
}
/// Reads the bounded manifest from an explicit local install source.
pub fn local_package_source(path: &Path, cwd: &Path) -> crate::Result<InstallSource> {
    let directory = crate::normalize_launch_path(path, cwd)?;
    let input =
        rsi_files_native_fs::open_absolute_directory_no_follow(&directory).map_err(error)?;
    let mut manifest = Vec::new();
    rsi_files_native_fs::open_relative_file_no_follow(&input, Path::new("package.json"))
        .map_err(error)?
        .take(rsi_packages::MAX_DOCUMENT as u64 + 1)
        .read_to_end(&mut manifest)
        .map_err(error)?;
    Manifest::parse(&manifest).map_err(error)?;
    Ok(InstallSource {
        directory,
        manifest,
        provenance: Provenance::Local,
    })
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Imported {
    format: u32,
    directories: Vec<String>,
}
fn imported(value: serde_json::Value) -> crate::Result<Imported> {
    rsi_counters::observe!(Serialization);
    let result: Imported = serde_json::from_value(value).map_err(error)?;
    if result.format != 1 || result.directories.is_empty() || result.directories.len() > 128 {
        return Err(error("import result format or capacity"));
    }
    let mut names = BTreeSet::new();
    for name in &result.directories {
        rsi_packages::validate_identifier(name).map_err(error)?;
        if !names.insert(name) {
            return Err(error("duplicate import directory"));
        }
    }
    Ok(result)
}

/// Resolves one installed importer and atomically publishes its complete result.
pub async fn import_packages(
    store: Arc<PackageStore>,
    invocation: PackageImport,
    workspace: &Path,
    temporary_root: &Path,
    protocols: Vec<rsi_api_protocol::ProtocolDescriptor>,
    stop: CancellationToken,
) -> crate::Result<PackageAdmission> {
    let prepared = prepare_import(&store, invocation, workspace, temporary_root, &stop)
        .await?
        .ok_or_else(|| error("import cancelled"))?;
    prepared
        .publish(move |sources, names, target| {
            let resolution = store
                .install_checked(sources, &[], &protocols, target, || producer_active(&stop))?;
            Ok(PackageAdmission { resolution, names })
        })
        .await
}

/// Resolves the installed importer and pins candidates without changing selections.
/// Returns `None` after a cancelled importer and its admission have settled.
pub async fn stage_packages(
    store: Arc<PackageStore>,
    invocation: PackageImport,
    workspace: &Path,
    temporary_root: &Path,
    protocols: Vec<rsi_api_protocol::ProtocolDescriptor>,
    stop: CancellationToken,
    profile: String,
) -> crate::Result<Option<rsi_packages::StagedPackages>> {
    let Some(prepared) =
        prepare_import(&store, invocation, workspace, temporary_root, &stop).await?
    else {
        return Ok(None);
    };
    let producer = stop.clone();
    let result = prepared
        .publish(move |sources, _, target| {
            settled_stage(
                store.stage_for_process(&profile, sources, &protocols, target, || {
                    producer_active(&producer)
                }),
                &producer,
            )
        })
        .await?;
    // The importer and the blocking admission have both settled before cancellation
    // is acknowledged. No lease escapes a cancelled stage.
    Ok(result.filter(|_| !stop.is_cancelled()))
}

fn settled_stage<T>(
    result: rsi_packages::Result<T>,
    stop: &CancellationToken,
) -> rsi_packages::Result<Option<T>> {
    match result {
        Err(rsi_packages::Error::Invalid(reason))
            if stop.is_cancelled() && reason == "import cancelled" =>
        {
            Ok(None)
        }
        result => result.map(|value| (!stop.is_cancelled()).then_some(value)),
    }
}

fn producer_active(stop: &CancellationToken) -> rsi_packages::Result<()> {
    if stop.is_cancelled() {
        Err(rsi_packages::Error::Invalid("import cancelled".into()))
    } else {
        Ok(())
    }
}
struct PreparedImport {
    scratch: tempfile::TempDir,
    lease: Arc<rsi_packages::PackageLease>,
    sources: Vec<InstallSource>,
    names: Vec<String>,
}
impl PreparedImport {
    async fn publish<T: Send + 'static>(
        self,
        publish: impl FnOnce(&[InstallSource], Vec<String>, &str) -> rsi_packages::Result<T>
        + Send
        + 'static,
    ) -> crate::Result<T> {
        tokio::task::spawn_blocking(move || {
            let _resources = (self.scratch, self.lease);
            publish(
                &self.sources,
                self.names,
                &format!("{}-{}", std::env::consts::OS, std::env::consts::ARCH),
            )
        })
        .await
        .map_err(error)?
        .map_err(error)
    }
}
async fn prepare_import(
    store: &Arc<PackageStore>,
    invocation: PackageImport,
    workspace: &Path,
    temporary_root: &Path,
    stop: &CancellationToken,
) -> crate::Result<Option<PreparedImport>> {
    if !workspace.is_absolute() || !temporary_root.is_absolute() {
        return Err(error(
            "package import requires absolute workspace and scratch roots",
        ));
    }
    if let Some(options) = &invocation.options
        && (!options.is_object()
            || rsi_counters::observe!(Serialization, serde_json::to_vec(options))
                .map_err(error)?
                .len()
                > 64 * 1024)
    {
        return Err(error("invalid importer options"));
    }
    let scratch = import_scratch(temporary_root)?;
    let root = scratch.path();
    let generation = format!(
        "import-{}",
        root.file_name()
            .and_then(|name| name.to_str())
            .ok_or_else(|| error("temporary path is not UTF-8"))?
    );
    let store = Arc::clone(store);
    let (resolved, generation) = tokio::task::spawn_blocking(move || {
        store
            .package_importer(
                &invocation.package,
                invocation.digest.as_deref(),
                &invocation.export,
                &generation,
            )
            .map(|resolved| (resolved, generation))
    })
    .await
    .map_err(error)?
    .map_err(error)?;
    if stop.is_cancelled() {
        return Ok(None);
    }
    let stage = root.join("staging");
    std::fs::create_dir(&stage).map_err(error)?;
    let launch = rsi_extension::Launch {
        program: invocation.program,
        arguments: resolved.arguments,
        cwd: resolved.cwd,
        environment: private_environment(root)?,
        generation,
    };
    let running = start_importer(root, launch, resolved.package.clone()).await?;
    let result = async {
        let connection = running.lookup_local::<rsi_extension::ExtensionContract>()
            .ok_or_else(|| error("importer failed to activate"))?;
        let cancellation = stop.child_token();
        let mut payload = json!({"format":1,"staging":stage,
            "workspace":workspace,"specifications":invocation.specifications,
            "importer":{"package":resolved.package.manifest().name,"digest":resolved.package.digest(),"dependencies":resolved.package.manifest().dependencies}});
        if let Some(options) = invocation.options { payload["options"] = options; }
        let request = connection.request("package.import", payload, cancellation.clone());
        let result = tokio::select! {
            result = tokio::time::timeout(Duration::from_mins(10), request) => result.map_err(error).and_then(|result| result.map_err(error)),
            () = stop.cancelled() => Err(error("import cancelled")),
        };
        cancellation.cancel();
        imported(result?)
    }.await;
    if !running.shutdown().await.is_clean() {
        let retained = scratch.keep();
        return Err(error(format!(
            "importer did not settle; staging retained at {}",
            retained.display()
        )));
    }
    if stop.is_cancelled() {
        return Ok(None);
    }
    let imported = result?;
    let (sources, names) = imported_sources(&imported, &stage, root)?;
    if stop.is_cancelled() {
        return Ok(None);
    }
    Ok(Some(PreparedImport {
        scratch,
        lease: resolved.package,
        sources,
        names,
    }))
}

fn import_scratch(parent: &Path) -> crate::Result<tempfile::TempDir> {
    std::fs::create_dir_all(parent).map_err(error)?;
    let parent =
        rsi_workspace_protocol::canonical_native_path(parent.canonicalize().map_err(error)?);
    let scratch = tempfile::Builder::new()
        .prefix("rsi-import-")
        .tempdir_in(parent)
        .map_err(error)?;
    #[cfg(windows)]
    let _private = rsi_files_native_fs::set_private_directory_permissions_no_follow(scratch.path())
        .map_err(error)?;
    Ok(scratch)
}

fn imported_sources(
    imported: &Imported,
    stage: &Path,
    root: &Path,
) -> crate::Result<(Vec<InstallSource>, Vec<String>)> {
    let sources = imported
        .directories
        .iter()
        .map(|name| local_package_source(&stage.join(name), root))
        .collect::<crate::Result<Vec<_>>>()?;
    let names = sources
        .iter()
        .map(|source| Manifest::parse(&source.manifest).map(|m| m.name))
        .collect::<rsi_packages::Result<Vec<_>>>()
        .map_err(error)?;
    Ok((sources, names))
}

fn private_environment(root: &Path) -> crate::Result<BTreeMap<String, String>> {
    let mut environment = importer_environment(std::env::vars_os());
    for (key, directory) in [
        ("HOME", "home"),
        ("USERPROFILE", "home"),
        ("TMP", "temporary"),
        ("TEMP", "temporary"),
        ("TMPDIR", "temporary"),
        ("XDG_CONFIG_HOME", "config"),
        ("XDG_DATA_HOME", "data"),
        ("XDG_CACHE_HOME", "cache"),
        ("XDG_STATE_HOME", "state"),
    ] {
        let path = root.join(directory);
        std::fs::create_dir_all(&path).map_err(error)?;
        environment.insert(
            key.into(),
            path.into_os_string()
                .into_string()
                .map_err(|_| error("temporary path is not UTF-8"))?,
        );
    }
    Ok(environment)
}

fn importer_environment(
    variables: impl IntoIterator<Item = (std::ffi::OsString, std::ffi::OsString)>,
) -> BTreeMap<String, String> {
    rsi_shell_native::scrub_child_environment(variables)
        .into_iter()
        .filter_map(|(name, value)| {
            let key = name.into_string().ok()?;
            let value = value.into_string().ok()?;
            [
                "SystemRoot",
                "WINDIR",
                "PATH",
                "LANG",
                "HTTP_PROXY",
                "HTTPS_PROXY",
                "NO_PROXY",
            ]
            .iter()
            .any(|allowed| key.eq_ignore_ascii_case(allowed))
            .then_some((key, value))
        })
        .collect()
}

async fn start_importer(
    root: &Path,
    launch: rsi_extension::Launch,
    lease: Arc<rsi_packages::PackageLease>,
) -> crate::Result<rsi_host::RunningHost> {
    let mut builder = HostBuilder::new(
        HostPaths::new(
            root.join("config"),
            root.join("data"),
            root.join("state"),
            root.join("cache"),
            root.join("tmp"),
        )
        .map_err(error)?,
    );
    builder
        .register_local_contract::<rsi_process::ProcessContract>()
        .map_err(error)?;
    builder
        .register_local_contract::<rsi_process::DuplexProcessContract>()
        .map_err(error)?;
    builder
        .register_local_contract::<rsi_sandbox::SandboxContract>()
        .map_err(error)?;
    builder
        .register_local_contract::<rsi_extension::ExtensionContract>()
        .map_err(error)?;
    for (name, factory) in [
        (
            "process",
            Arc::new(rsi_process_local::ProcessLocalFactory) as Arc<dyn rsi_meta::PluginFactory>,
        ),
        (
            "sandbox",
            Arc::new(rsi_sandbox_local::SandboxLocalFactory::default()),
        ),
        (
            "importer",
            Arc::new(
                rsi_extension::ExtensionFactory::new(Arc::new(rsi_extension::RejectRequests))
                    .retaining(lease)
                    .with_launch(launch)
                    .map_err(error)?,
            ),
        ),
    ] {
        builder
            .register_linked(name, "1", UpdateMode::RestartRequired, factory)
            .map_err(error)?;
    }
    builder
        .build()
        .map_err(error)?
        .start(Profile::new([
            ProfileEntry::new("process", "process", json!({})),
            ProfileEntry::new("sandbox", "sandbox", json!({})),
            ProfileEntry::new("importer", "importer", serde_json::Value::Null),
        ]))
        .await
        .map_err(error)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn importer_selection_enforces_names_program_and_utf8_limits_before_io() {
        let exe = std::env::current_exe().unwrap();
        let admit = |specs| PackageImport::new("tools", "install", exe.clone(), specs);
        assert!(admit(vec!["x".repeat(512); 128]).is_ok());
        for invalid in [
            vec![],
            vec!["x".into(); 129],
            vec![String::new()],
            vec!["nul\0here".into()],
            vec!["é".repeat(32768), "1".into()],
        ] {
            assert!(admit(invalid).is_err());
        }
        for (package, export, program) in [
            ("../pkg", "install", exe.clone()),
            ("tools", "", exe),
            ("tools", "install", PathBuf::from("relative")),
        ] {
            assert!(PackageImport::new(package, export, program, vec!["x".into()]).is_err());
        }
    }

    #[test]
    fn import_scratch_uses_the_selected_parent_and_removes_only_its_children() {
        let root = tempfile::tempdir().unwrap();
        let parent = root.path().join("导入 scratch");
        std::fs::create_dir(&parent).unwrap();
        let unknown = parent.join("user-owned.txt");
        std::fs::write(&unknown, b"retain").unwrap();
        let first = import_scratch(&parent).unwrap();
        let second = import_scratch(&parent).unwrap();
        let canonical =
            rsi_workspace_protocol::canonical_native_path(parent.canonicalize().unwrap());
        assert_eq!(first.path().parent(), Some(canonical.as_path()));
        assert_eq!(second.path().parent(), Some(canonical.as_path()));
        assert_ne!(first.path(), second.path());
        std::fs::write(first.path().join("partial"), b"scratch").unwrap();
        drop((first, second));
        assert_eq!(std::fs::read_dir(&parent).unwrap().count(), 1);
        assert_eq!(std::fs::read(unknown).unwrap(), b"retain");
    }

    #[tokio::test]
    async fn cancellation_preserves_concurrent_admission_failures() {
        for failure in [
            rsi_packages::Error::Trust("rollback".into()),
            rsi_packages::Error::Invalid("capacity".into()),
            rsi_packages::Error::Io(std::io::Error::other("disk full")),
        ] {
            let stop = CancellationToken::new();
            let (send, receive) = tokio::sync::oneshot::channel();
            let admitted = tokio::spawn({
                let stop = stop.clone();
                async move {
                    let result: rsi_packages::Result<()> = receive.await.unwrap();
                    settled_stage(result, &stop)
                }
            });
            stop.cancel();
            let message = failure.to_string();
            send.send(Err(failure)).unwrap();
            assert_eq!(admitted.await.unwrap().unwrap_err().to_string(), message);
            assert!(
                settled_stage(producer_active(&stop), &stop)
                    .unwrap()
                    .is_none()
            );
            assert!(settled_stage(Ok(()), &stop).unwrap().is_none());
        }
    }
    #[test]
    fn importer_keeps_only_noncredential_network_settings_and_os_inputs() {
        let variables = [
            ("https_proxy", "http://127.0.0.1:8080"),
            ("HTTP_PROXY", "http://user:pass@proxy"),
            ("NO_PROXY", "localhost"),
            ("API_KEY", "unrelated"),
            ("NODE_OPTIONS", "--inspect"),
            ("PATH", "bin"),
        ];
        let env = importer_environment(variables.map(|(name, value)| (name.into(), value.into())));
        assert_eq!(env.len(), 3);
        assert_eq!(env["https_proxy"], "http://127.0.0.1:8080");
        assert_eq!(env["NO_PROXY"], "localhost");
        assert_eq!(env["PATH"], "bin");
    }
    #[test]
    fn result_refuses_escape_duplicates_and_unknown_fields() {
        for value in [
            json!({"format":1,"directories":["../outside"]}),
            json!({"format":1,"directories":["a","a"]}),
            json!({"format":1,"directories":["a"],"extra":true}),
            json!({"format":2,"directories":["a"]}),
        ] {
            assert!(imported(value).is_err());
        }
        assert_eq!(
            imported(json!({"format":1,"directories":["plugin-one"]}))
                .unwrap()
                .directories,
            ["plugin-one"]
        );
    }
}
