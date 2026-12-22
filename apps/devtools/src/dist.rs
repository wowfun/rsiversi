//! Native paired publication; build inputs never inherit provider secrets.
mod addon;
mod options;
mod progress;
mod publication;
mod source;
use options::{Edition, Kind, Options, USAGE};
use progress::{Runner, Stage, build_lock};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    ffi::OsString,
    fs,
    path::{Path, PathBuf},
    process::{Command, Stdio},
};
type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

pub(crate) fn app_cache_root(root: &Path) -> PathBuf {
    match std::env::var_os("CARGO_TARGET_DIR") {
        Some(dir) if !dir.is_empty() => {
            let path = PathBuf::from(dir);
            if path.is_absolute() {
                path
            } else {
                root.join(path)
            }
        }
        _ => root.join("target"),
    }
    .join("rsi-app")
}

pub fn run(arguments: &[String]) -> std::result::Result<(), String> {
    execute(arguments).map_err(|error| format!("paired distribution: {error}"))
}
pub fn fixture_path(target: &str) -> std::result::Result<(), String> {
    let kind = Kind::parse(target).map_err(|error| error.to_string())?;
    if kind == Kind::AddonWorkbench {
        return Err("fixture-path requires tui, web or desktop".into());
    }
    let root = std::env::current_dir().map_err(|error| error.to_string())?;
    crate::require_repository_root(&root)?;
    let cache = app_cache_root(&root).join(kind.name());
    let id = publication::current(&cache)
        .map_err(|error| error.to_string())?
        .ok_or("no fixture publication")?;
    println!(
        "{}",
        cache.join("generations").join(id).join("bundle").display()
    );
    Ok(())
}
fn execute(arguments: &[String]) -> Result<()> {
    let root = command_path(std::env::current_dir()?.canonicalize()?);
    crate::require_repository_root(&root)?;
    if arguments
        .iter()
        .any(|arg| matches!(arg.as_str(), "--help" | "-h"))
    {
        println!("{USAGE}");
        return Ok(());
    }
    let options = Options::parse(arguments)?;
    if !cfg!(any(target_os = "linux", windows)) {
        return Err("paired distribution requires Linux or Windows".into());
    }
    if options.kind == Kind::AddonWorkbench {
        let cache = app_cache_root(&root);
        let lock = build_lock(&cache)?;
        return addon::run(&root, &cache, &options, lock);
    }
    produce(&root, &options)?;
    Ok(())
}

fn produce(root: &Path, options: &Options) -> Result<()> {
    let cache = app_cache_root(root);
    let started = std::time::Instant::now();
    describe(options);
    let _lock = build_lock(&cache)?;
    if let Some(output) = &options.output {
        validate_external_output(&cache, output)?;
    }
    let publication = cache.join(options.kind.name());
    let managed = options.output.is_none();
    let id = format!(
        "{:020}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)?
            .as_nanos()
    );
    if !publication::valid_id(&id) {
        return Err("publication timestamp exceeds the generation identifier bound".into());
    }
    let output = options
        .output
        .clone()
        .unwrap_or_else(|| publication.join("generations").join(&id));
    if output.exists() {
        return Err("output must be a new absolute directory".into());
    }
    let output = if managed {
        fs::create_dir_all(&output)?;
        output
    } else {
        claim_external_output(&cache, &output, |path| {
            fs::create_dir_all(path.parent().ok_or("output has no parent")?)?;
            fs::create_dir(path)?;
            Ok(())
        })?
    };
    if managed {
        fs::create_dir_all(publication.join("leases"))?;
        fs::File::create_new(publication.join("leases").join(&id))?;
    }
    diagnostic!(
        "Output: {}\nLog: {}",
        output.display(),
        output.join("build.log").display()
    );
    let _family = finish_build(
        || build(root, &cache, &output, options, managed),
        &publication,
        &output,
        managed,
        &id,
    )?;
    let binary = if options.kind == Kind::Desktop {
        "rsi-desktop"
    } else {
        "rsi"
    };
    diagnostic!(
        "Finished {} in {:.1}s.\nRun: \"{}\" {}",
        options.kind.name(),
        started.elapsed().as_secs_f64(),
        output.join("bundle").join(executable(binary)).display(),
        if options.kind == Kind::Desktop {
            ""
        } else {
            options.kind.name()
        }
    );
    // External callers own output through settlement. Managed consumers acquire
    // their generation lease at launch; returning from dist does not pin current.
    Ok(())
}
fn describe(options: &Options) {
    if options.kind == Kind::AddonWorkbench {
        diagnostic!(
            "Building workbench fixture from the current Web publication's recorded recipe"
        );
        return;
    }
    diagnostic!(
        "Building {} ({}, edition={}, {})",
        options.kind.name(),
        if options.debug { "debug" } else { "release" },
        options.edition.name(),
        std::env::consts::OS
    );
    diagnostic!(
        "Cargo jobs: {}",
        std::env::var("CARGO_BUILD_JOBS").map_or_else(
            |_| "determined by Cargo configuration".into(),
            |jobs| format!("{jobs} (CARGO_BUILD_JOBS)")
        )
    );
    diagnostic!(
        "Includes: native rsi{}, SSH helper: {}",
        if options.kind == Kind::Desktop {
            ", Web assets and Desktop"
        } else if options.kind.web() {
            ", Web assets"
        } else {
            " (TUI, CLI, Headless, ACP, HTTP API and management)"
        },
        if options.helper() {
            "release"
        } else {
            "not included"
        }
    );
    if options.kind == Kind::Tui && !options.helper() && cfg!(target_os = "linux") {
        diagnostic!(
            "SSH targets unavailable in this package; rebuild with --with-ssh-helper for product remote execution."
        );
    }
}
fn finish_build(
    build: impl FnOnce() -> Result<String>,
    cache: &Path,
    output: &Path,
    managed: bool,
    id: &str,
) -> Result<String> {
    let result = match std::panic::catch_unwind(std::panic::AssertUnwindSafe(build)) {
        Ok(result) => result.map_err(|error| ("build", error)),
        Err(_) => Err(("panic", "paired build panicked".into())),
    }
    .and_then(|family| {
        if managed {
            publication::publish(cache, id).map_err(|error| ("publication", error))?;
        }
        Ok(family)
    });
    match result {
        Ok(family) => {
            if managed && let Err(cleanup) = publication::collect(cache) {
                diagnostic!("publication succeeded; collection: {cleanup}");
            }
            println!(
                "{}",
                json!({"event":"application-distribution-built", "bundle":output.join("bundle"), "family_sha256":family})
            );
            Ok(family)
        }
        Err((category, error)) => {
            if let Err(evidence) = fs::write(
                output.join("failure.json"),
                json!({"stage":"paired-build", "error_type":category}).to_string(),
            ) {
                diagnostic!("failure evidence: {evidence}");
            }
            if managed
                && category != "panic"
                && let Err(cleanup) = publication::collect(cache)
            {
                diagnostic!("collection: {cleanup}");
            }
            Err(format!("{error}; evidence: {}", output.display()).into())
        }
    }
}
pub(crate) fn validate_external_output(cache: &Path, output: &Path) -> Result<()> {
    if output
        .components()
        .any(|part| matches!(part, std::path::Component::ParentDir))
    {
        return Err("output cannot contain parent traversal".into());
    }
    let mut ancestor = output;
    let mut suffix = Vec::new();
    let mut resolved = loop {
        match ancestor.canonicalize() {
            Ok(path) => break path,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                suffix.push(
                    ancestor
                        .file_name()
                        .ok_or("output has no existing ancestor")?,
                );
                ancestor = ancestor.parent().ok_or("output has no parent")?;
            }
            Err(error) => return Err(error.into()),
        }
    };
    for name in suffix.into_iter().rev() {
        resolved.push(name);
    }
    if resolved.starts_with(cache.canonicalize()?) {
        return Err("external output must be outside the managed publication cache".into());
    }
    Ok(())
}
fn claim_external_output(
    cache: &Path,
    output: &Path,
    claim: impl FnOnce(&Path) -> Result<()>,
) -> Result<PathBuf> {
    validate_external_output(cache, output)?;
    claim(output)?;
    let output = command_path(output.canonicalize()?);
    validate_external_output(cache, &output)?;
    Ok(output)
}
pub fn fixture_build(arguments: &[String]) -> std::result::Result<(), String> {
    (|| -> Result<()> {
        let [name, report] = arguments else {
            return Err(
                "usage: rsi-app-tools fixture-build profile-leaf-probe ABSOLUTE_NEW_REPORT".into(),
            );
        };
        if name != "profile-leaf-probe" || !Path::new(report).is_absolute() {
            return Err(
                "fixture-build requires profile-leaf-probe and a new absolute report directory"
                    .into(),
            );
        }
        let root = command_path(std::env::current_dir()?.canonicalize()?);
        crate::require_repository_root(&root)?;
        let cache = app_cache_root(&root);
        let _lock = build_lock(&cache)?;
        addon::build_probe(&cache, Path::new(report))
    })()
    .map_err(|error| error.to_string())
}
pub fn gc(arguments: &[String]) -> std::result::Result<(), String> {
    collect_selected(arguments).map_err(|error| format!("application collection: {error}"))
}
fn collect_selected(arguments: &[String]) -> Result<()> {
    let kinds = match arguments {
        [] => Kind::APPLICATIONS.to_vec(),
        [value] if value == "all" => Kind::APPLICATIONS.to_vec(),
        [value] if matches!(value.as_str(), "tui" | "web" | "desktop") => vec![Kind::parse(value)?],
        [value] if matches!(value.as_str(), "--help" | "-h") => {
            println!("usage: rsi-app-tools gc [tui|web|desktop|all]");
            return Ok(());
        }
        _ => return Err("usage: rsi-app-tools gc [tui|web|desktop|all]".into()),
    };
    let root = command_path(std::env::current_dir()?.canonicalize()?);
    crate::require_repository_root(&root)?;
    let cache = app_cache_root(&root);
    let _lock = build_lock(&cache)?;
    let mut removed = BTreeMap::new();
    for kind in kinds {
        removed.insert(kind.name(), publication::collect(&cache.join(kind.name()))?);
    }
    println!("{}", json!({"event":"application-gc", "removed":removed}));
    Ok(())
}
fn executable(name: &str) -> String {
    format!("{name}{}", std::env::consts::EXE_SUFFIX)
}
pub(crate) fn command_path(path: PathBuf) -> PathBuf {
    // Node's JS module resolver does not consistently accept verbatim Win32 paths.
    // Keep canonical identity, but use the ordinary absolute spelling at process boundaries.
    #[cfg(windows)]
    if let Some(text) = path.to_str() {
        if let Some(unc) = text.strip_prefix(r"\\?\UNC\") {
            return format!(r"\\{unc}").into();
        }
        if let Some(drive) = text.strip_prefix(r"\\?\") {
            return drive.into();
        }
    }
    path
}
fn hash(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}
fn hash_file(path: &Path) -> Result<String> {
    use std::io::{ErrorKind, Read};
    let mut file = fs::File::open(path)?;
    let mut digest = Sha256::new();
    let mut buffer = [0_u8; 16 * 1024];
    loop {
        match file.read(&mut buffer) {
            Ok(0) => return Ok(format!("{:x}", digest.finalize())),
            Ok(count) => digest.update(&buffer[..count]),
            Err(error) if error.kind() == ErrorKind::Interrupted => (),
            Err(error) => return Err(error.into()),
        }
    }
}
fn capture_workspace(cache: &Path, kind: Kind) -> Result<PathBuf> {
    let build = cache.join("build");
    let work = build.join(kind.name());
    for dir in [&build, &work] {
        fs::create_dir_all(dir)?;
        if !fs::symlink_metadata(dir)?.is_dir() {
            return Err("fixture staging requires ordinary directories".into());
        }
    }
    Ok(work)
}
#[allow(clippy::too_many_lines)] // One ordered producer binds captured source, toolchains, compilation and receipt before publication.
fn build(
    root: &Path,
    cache: &Path,
    output: &Path,
    options: &Options,
    managed: bool,
) -> Result<String> {
    let work = capture_workspace(cache, options.kind)?;
    let captured = work.join("source");
    let manifest_path = work.join("build-family.json");
    let capture = Stage::new("Capture and verify source");
    let files = source::capture(root, &captured)?;
    capture.complete();
    let profile = if options.debug { "debug" } else { "release" };
    let mut runner = Runner::new(
        captured.clone(),
        environment(cache)?,
        output.join("build.log"),
        options.verbose,
    )?;
    let tools_stage = Stage::new("Validate selected toolchains");
    let rustc = runner.version("rustc", &["-vV"])?;
    let cargo = runner.version("cargo", &["-V"])?;
    let target = rustc
        .lines()
        .find_map(|l| l.strip_prefix("host: "))
        .ok_or("rustc did not report a host")?
        .to_owned();
    let supported_helper = helper_target(&target)?;
    let helper_target = if options.helper() {
        supported_helper
    } else {
        None
    };
    let helper = if let Some(target) = &helper_target {
        let cc = std::env::var("RSI_MUSL_CC").unwrap_or_else(|_| "musl-gcc".into());
        if std::env::var_os("RSI_MUSL_CC").is_some() && !Path::new(&cc).is_absolute() {
            return Err("RSI_MUSL_CC must be absolute".into());
        }
        let version = runner.version(&cc, &["--version"])?;
        let compiler = resolve_program(&cc, runner.environment.get(std::ffi::OsStr::new("PATH")))?
            .canonicalize()?;
        let compiler_sha256 = hash_file(&compiler)?;
        runner.environment.insert(
            format!(
                "CARGO_TARGET_{}_LINKER",
                target.to_uppercase().replace('-', "_")
            )
            .into(),
            cc.clone().into(),
        );
        runner
            .environment
            .insert(format!("CC_{}", target.replace('-', "_")).into(), cc.into());
        json!({"target":target,"profile":"release","compiler":version,"compiler_sha256":compiler_sha256})
    } else {
        Value::Null
    };
    let tools = if options.kind.web() {
        let node = runner.version("node", &["--version"])?;
        let mut tools = json!({"node":node});
        if options.kind == Kind::Desktop && cfg!(target_os = "linux") {
            tools["gtk3"] = runner
                .version("pkg-config", &["--modversion", "gtk+-3.0"])?
                .into();
            tools["webkitgtk41"] = runner
                .version("pkg-config", &["--modversion", "webkit2gtk-4.1"])?
                .into();
        }
        tools
    } else {
        json!({})
    };
    tools_stage.complete();
    let mut packages = vec!["rsi-cli"];
    if options.kind == Kind::Desktop {
        packages.push("rsi-desktop");
    }
    if helper_target.is_some() {
        packages.push("rsi-ssh-helper-app");
    }
    let features: Vec<&str> = match options.edition {
        Edition::Core => Vec::new(),
        Edition::Full => vec!["full"],
    };
    let manifest = json!({"format":1,"files":files,"rustc":rustc,"cargo":cargo,"target":target,"worker_target":Value::Null,"profile":profile,"edition":options.edition.name(),"helper":helper,"document_toolchain":tools,"packages":packages,"default_features":true,"features":features,"managed":managed,"flags":{"RUSTFLAGS":std::env::var("RUSTFLAGS").unwrap_or_default(),"CARGO_ENCODED_RUSTFLAGS":std::env::var("CARGO_ENCODED_RUSTFLAGS").unwrap_or_default()}});
    let bytes = serde_json::to_vec(&manifest)?;
    if bytes.len() > 16 * 1024 * 1024 {
        return Err("source manifest exceeds 16 MiB".into());
    }
    let family = source::write_manifest(&manifest_path, &bytes)?;
    runner.environment.insert(
        "RSI_BUILD_FAMILY_MANIFEST".into(),
        manifest_path.into_os_string(),
    );
    runner
        .environment
        .insert("RSI_BUILD_FAMILY_SHA256".into(), family.clone().into());
    runner
        .environment
        .insert("RSI_WEB_BUNDLE_ID".into(), family.clone().into());
    runner.environment.insert(
        "CARGO_TARGET_DIR".into(),
        work.join("target").into_os_string(),
    );
    let bundle = output.join("bundle");
    fs::create_dir(&bundle)?;
    if managed {
        fs::write(bundle.join(".rsi-generation.lock"), b"")?;
    }
    source::verify(&captured, &files)?;
    if options.kind.web() {
        runner.run(
            "Install captured Web build dependencies",
            if cfg!(windows) { "npm.cmd" } else { "npm" },
            &[
                "ci",
                "--prefix",
                "apps/web",
                "--ignore-scripts",
                "--prefer-offline",
                "--no-audit",
                "--no-fund",
            ],
        )?;
    }
    let mut cli_args = vec![
        "build", "--locked", "--target", &target, "-p", "rsi-cli", "--bins",
    ];
    if options.edition == Edition::Full {
        cli_args.extend(["--features", "full"]);
    }
    if !options.debug {
        cli_args.push("--release");
    }
    runner.run("Compile native CLI application", "cargo", &cli_args)?;
    if options.kind == Kind::Desktop {
        let mut desktop_args = vec![
            "build",
            "--locked",
            "--target",
            &target,
            "-p",
            "rsi-desktop",
            "--bins",
        ];
        if !options.debug {
            desktop_args.push("--release");
        }
        runner.run("Compile native Desktop application", "cargo", &desktop_args)?;
    }
    if let Some(target) = &helper_target {
        runner.run(
            "Compile SSH helper (release)",
            "cargo",
            &[
                "build",
                "--locked",
                "--target",
                target,
                "-p",
                "rsi-ssh-helper-app",
                "--release",
            ],
        )?;
    }
    let assets = bundle.join("assets");
    if options.kind.web() {
        let mut args = vec![
            "apps/web/build.mjs",
            assets.to_str().ok_or("non-Unicode output path")?,
        ];
        if options.debug {
            args.push("--dev");
        }
        runner.run("Build Web launcher bundle", "node", &args)?;
    }
    let packaging = Stage::new("Verify captured inputs and publish artifacts");
    source::verify(&captured, &files)?;
    let mut artifacts = BTreeMap::new();
    let mut binaries = vec!["rsi"];
    if options.kind == Kind::Desktop {
        binaries.push("rsi-desktop");
    }
    for binary in binaries {
        let name = executable(binary);
        let destination = bundle.join(&name);
        fs::copy(
            work.join("target").join(&target).join(profile).join(&name),
            &destination,
        )?;
        source::executable(&destination)?;
        artifacts.insert(name, hash_file(&destination)?);
    }
    if target.contains("-windows-")
        && let Some(conpty_source) = cache.parent().map(|dir| dir.join("conpty"))
        && conpty_source.join("conpty.dll").is_file()
        && conpty_source.join("OpenConsole.exe").is_file()
    {
        let conpty_dest = bundle.join("conpty");
        fs::create_dir_all(&conpty_dest)?;
        for file in ["conpty.dll", "OpenConsole.exe"] {
            let destination = conpty_dest.join(file);
            fs::copy(conpty_source.join(file), &destination)?;
            artifacts.insert(format!("conpty/{file}"), hash_file(&destination)?);
        }
    }
    if let Some(target) = &helper_target {
        let destination = bundle.join("rsi-ssh-helper");
        fs::copy(
            work.join("target")
                .join(target)
                .join("release/rsi-ssh-helper"),
            &destination,
        )?;
        source::executable(&destination)?;
        artifacts.insert("rsi-ssh-helper".into(), hash_file(&destination)?);
    }
    if options.kind.web() {
        for entry in fs::read_dir(&assets)? {
            let entry = entry?;
            if entry.file_type()?.is_file() {
                artifacts.insert(
                    format!("assets/{}", entry.file_name().to_string_lossy()),
                    hash_file(&entry.path())?,
                );
            }
        }
    }
    fs::write(bundle.join("build-family.json"), &bytes)?;
    fs::write(
        bundle.join("receipt.json"),
        serde_json::to_vec_pretty(
            &json!({"format":2,"family_sha256":family,"target":target,"profile":profile,"kind":options.kind.name(),"mode":"published","helper_target":helper_target,"artifacts":artifacts}),
        )?,
    )?;
    packaging.complete();
    Ok(family)
}
fn helper_target(native: &str) -> Result<Option<String>> {
    if native == "x86_64-pc-windows-msvc" {
        return Ok(None);
    }
    let cpu = native.split('-').next().ok_or("missing target CPU")?;
    if matches!(cpu, "x86_64" | "aarch64") && native.contains("-linux-") {
        Ok(Some(format!("{cpu}-unknown-linux-musl")))
    } else {
        Err(format!("unsupported publication target: {native}").into())
    }
}
fn environment_declaration(declaration: &str) -> Result<(&str, Option<&str>)> {
    let (key, suffix) = declaration
        .split_once('=')
        .map_or((declaration, None), |(key, suffix)| (key, Some(suffix)));
    if key.is_empty()
        || !key.as_bytes()[0].is_ascii_alphabetic() && !key.starts_with('_')
        || !key
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"_()".contains(&byte))
    {
        return Err("invalid build environment declaration".into());
    }
    if let Some(suffix) = suffix
        && suffix.split('/').any(|part| {
            part.is_empty()
                || !part.bytes().all(|byte| {
                    byte.is_ascii_lowercase() || byte.is_ascii_digit() || b"_-".contains(&byte)
                })
        })
    {
        return Err("invalid private build directory".into());
    }
    Ok((key, suffix))
}
fn environment(cache: &Path) -> Result<BTreeMap<OsString, OsString>> {
    let mut values = BTreeMap::new();
    for declaration in include_str!("../build-environment.txt").lines() {
        let (key, suffix) = environment_declaration(declaration)?;
        if let Some(suffix) = suffix {
            let path = cache.join(suffix);
            fs::create_dir_all(&path)?;
            values.insert(key.into(), path.into_os_string());
        } else if let Some(value) = std::env::var_os(key) {
            values.insert(key.into(), value);
        }
    }
    let home = std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" })
        .ok_or("missing user home")?;
    for (key, suffix) in [("CARGO_HOME", ".cargo"), ("RUSTUP_HOME", ".rustup")] {
        values
            .entry(key.into())
            .or_insert_with(|| Path::new(&home).join(suffix).into_os_string());
    }
    values.insert("CI".into(), "true".into());
    Ok(values)
}
fn read_manifest(path: &Path) -> Result<Value> {
    Ok(serde_json::from_slice(&manifest_bytes(path)?)?)
}
fn manifest_bytes(path: &Path) -> Result<Vec<u8>> {
    use std::io::Read;
    let mut bytes = Vec::new();
    fs::File::open(path)?
        .take(16 * 1024 * 1024 + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() > 16 * 1024 * 1024 {
        return Err("source manifest exceeds 16 MiB".into());
    }
    Ok(bytes)
}
fn resolve_program(name: &str, path: Option<&OsString>) -> Result<PathBuf> {
    if Path::new(name).is_absolute() {
        return Ok(name.into());
    }
    std::env::split_paths(path.ok_or("missing tool PATH")?)
        .map(|part| part.join(name))
        .find(|path| path.is_file())
        .ok_or_else(|| format!("tool not found: {name}").into())
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn panics_retain_evidence_without_attempting_collection() {
        let root = tempfile::tempdir().unwrap();
        for id in 1..=3 {
            let bundle = root
                .path()
                .join("generations")
                .join(format!("{id:020}"))
                .join("bundle");
            fs::create_dir_all(&bundle).unwrap();
            fs::write(bundle.join("receipt.json"), b"{}").unwrap();
        }
        let id = "00000000000000000004";
        let output = root.path().join("generations").join(id);
        fs::create_dir(&output).unwrap();
        assert!(finish_build(|| panic!("fixture panic"), root.path(), &output, true, id).is_err());
        assert_eq!(
            read_manifest(&output.join("failure.json")).unwrap()["error_type"],
            "panic"
        );
        assert!(
            root.path()
                .join("generations/00000000000000000001")
                .exists()
        );
        assert!(!root.path().join("trash").exists());
    }
    #[test]
    fn successful_publication_is_not_reclassified_by_collection_failure() {
        let root = tempfile::tempdir().unwrap();
        let id = "00000000000000000001";
        let output = root.path().join("generations").join(id);
        fs::create_dir_all(output.join("bundle")).unwrap();
        fs::write(output.join("bundle/receipt.json"), b"{}").unwrap();
        fs::create_dir_all(root.path().join("trash/foreign")).unwrap();
        finish_build(|| Ok("family".into()), root.path(), &output, true, id).unwrap();
        assert_eq!(
            publication::current(root.path()).unwrap().as_deref(),
            Some(id)
        );
        assert!(!output.join("failure.json").exists());
    }
    #[test]
    fn publication_errors_and_panics_preserve_failure_categories() {
        let root = tempfile::tempdir().unwrap();
        let id = "00000000000000000001";
        publication::publish(root.path(), id).unwrap();
        for category in ["publication", "panic"] {
            let output = root.path().join(category);
            fs::create_dir(&output).unwrap();
            let result = finish_build(
                || {
                    assert!(category != "panic", "fixture build panic");
                    Ok("family".into())
                },
                root.path(),
                &output,
                true,
                "invalid",
            );
            assert!(
                result
                    .unwrap_err()
                    .to_string()
                    .contains(&output.display().to_string())
            );
            let evidence: Value =
                serde_json::from_slice(&fs::read(output.join("failure.json")).unwrap()).unwrap();
            assert_eq!(evidence["error_type"], category);
            assert_eq!(
                publication::current(root.path()).unwrap().as_deref(),
                Some(id)
            );
        }
    }
    #[test]
    fn cache_aliases_preserve_output_exclusion_and_canonical_identity() {
        let root = tempfile::tempdir().unwrap();
        let cache = root.path().join("cache");
        fs::create_dir(&cache).unwrap();
        for output in [
            cache.clone(),
            cache.join("generations/notes"),
            cache.join("generations/00000000000000000001"),
            cache.join("missing/../escape"),
        ] {
            assert!(
                validate_external_output(&cache, &output).is_err(),
                "{}",
                output.display()
            );
        }
        validate_external_output(&cache, &root.path().join("external/nested/new")).unwrap();
        let alias = root.path().join("alias");
        #[cfg(unix)]
        std::os::unix::fs::symlink(&cache, &alias).unwrap();
        #[cfg(windows)]
        assert!(
            Command::new("cmd.exe")
                .args(["/C", "mklink", "/J"])
                .arg(&alias)
                .arg(&cache)
                .output()
                .unwrap()
                .status
                .success()
        );
        #[cfg(any(unix, windows))]
        {
            assert!(validate_external_output(&cache, &alias.join("generations/notes")).is_err());
            assert_eq!(
                command_path(alias.canonicalize().unwrap()),
                command_path(cache.canonicalize().unwrap())
            );
        }
        assert!(!cache.join("generations").exists());
    }
    #[cfg(any(unix, windows))]
    #[test]
    fn external_output_rechecks_an_alias_replaced_during_creation() {
        let root = tempfile::tempdir().unwrap();
        let cache = root.path().join("cache");
        let outside = root.path().join("outside");
        let alias = root.path().join("alias");
        fs::create_dir(&cache).unwrap();
        fs::create_dir(&outside).unwrap();
        let link = |target: &Path| {
            #[cfg(unix)]
            std::os::unix::fs::symlink(target, &alias).unwrap();
            #[cfg(windows)]
            assert!(
                Command::new("cmd.exe")
                    .args(["/C", "mklink", "/J"])
                    .arg(&alias)
                    .arg(target)
                    .output()
                    .unwrap()
                    .status
                    .success()
            );
        };
        link(&outside);
        let output = alias.join("new-report");
        let error = claim_external_output(&cache, &output, |path| {
            #[cfg(unix)]
            fs::remove_file(&alias)?;
            #[cfg(windows)]
            fs::remove_dir(&alias)?;
            link(&cache);
            fs::create_dir(path)?;
            Ok(())
        })
        .unwrap_err();
        assert!(error.to_string().contains("outside the managed"));
        assert_eq!(fs::read_dir(cache.join("new-report")).unwrap().count(), 0);
        assert!(!outside.join("new-report").exists());
        let existing = root.path().join("existing");
        fs::create_dir(&existing).unwrap();
        assert!(
            claim_external_output(&cache, &existing, |path| Ok(fs::create_dir(path)?)).is_err()
        );
    }
    #[test]
    fn streamed_file_hash_matches_sha256_vectors_across_multiple_buffers() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("artifact");
        assert!(hash_file(&path).is_err());
        fs::write(&path, b"").unwrap();
        assert_eq!(
            hash_file(&path).unwrap(),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        fs::write(&path, vec![b'a'; 1_000_000]).unwrap();
        assert_eq!(
            hash_file(&path).unwrap(),
            "cdc76e5c9914fb9281a1c7e284d73e67f1809a48a497200e046d39ccc7112cd0"
        );
    }
    #[test]
    fn failed_evidence_write_preserves_build_error_and_still_collects() {
        let root = tempfile::tempdir().unwrap();
        let cache = root.path();
        for id in [
            "00000000000000000001",
            "00000000000000000002",
            "00000000000000000003",
        ] {
            let bundle = cache.join("generations").join(id).join("bundle");
            fs::create_dir_all(&bundle).unwrap();
            fs::write(bundle.join("receipt.json"), b"{}").unwrap();
        }
        publication::publish(cache, "00000000000000000003").unwrap();
        let output = cache.join("generations/00000000000000000004");
        fs::create_dir_all(output.join("failure.json")).unwrap();
        let error = finish_build(
            || Err("original compilation failure".into()),
            cache,
            &output,
            true,
            "00000000000000000004",
        )
        .unwrap_err()
        .to_string();
        assert!(error.contains("original compilation failure"), "{error}");
        assert!(error.contains(&output.display().to_string()), "{error}");
        assert!(!cache.join("generations/00000000000000000001").exists());
        assert_eq!(
            publication::current(cache).unwrap().as_deref(),
            Some("00000000000000000003")
        );
    }
    #[cfg(unix)]
    #[test]
    fn capture_rejects_redirected_staging_before_preparing_children() {
        let cache = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        std::os::unix::fs::symlink(outside.path(), cache.path().join("build")).unwrap();
        assert!(capture_workspace(cache.path(), Kind::Web).is_err());
        assert!(!outside.path().join("web").exists());
    }
    #[test]
    fn cached_manifests_are_bounded_before_json_admission() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("manifest.json");
        fs::File::create(&path)
            .unwrap()
            .set_len(16 * 1024 * 1024 + 1)
            .unwrap();
        assert!(
            read_manifest(&path)
                .unwrap_err()
                .to_string()
                .contains("16 MiB")
        );
        fs::write(&path, b"not JSON").unwrap();
        assert!(read_manifest(&path).is_err());
    }
    #[test]
    fn target_capabilities_and_arguments_are_explicit() {
        assert!(
            Options::parse(&["addon-workbench".into(), "relative/report".into()])
                .err()
                .unwrap()
                .to_string()
                .contains("absolute directory")
        );
        assert_eq!(helper_target("x86_64-pc-windows-msvc").unwrap(), None);
        assert_eq!(
            helper_target("aarch64-unknown-linux-gnu").unwrap(),
            Some("aarch64-unknown-linux-musl".into())
        );
        assert!(helper_target("aarch64-pc-windows-msvc").is_err());
        assert!(Options::parse(&["web".into(), "--debug".into(), "--debug".into()]).is_err());
        assert!(Options::parse(&["gc".into(), "--debug".into()]).is_err());
    }
}

#[cfg(test)]
mod environment_tests {
    #[test]
    fn declarations_match_shared_conformance() {
        let cases: Vec<serde_json::Value> =
            serde_json::from_str(include_str!("../build-environment-conformance.json")).unwrap();
        for case in cases {
            assert_eq!(
                super::environment_declaration(case["declaration"].as_str().unwrap()).is_ok(),
                case["valid"].as_bool().unwrap(),
                "{case}"
            );
        }
    }
}
