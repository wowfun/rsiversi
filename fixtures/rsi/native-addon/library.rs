use std::{
    path::{Path, PathBuf},
    process::Command,
};

pub fn build(root: &str, feature: Option<&str>) -> PathBuf {
    let mut target = Path::new(env!("CARGO_TARGET_TMPDIR")).join("native-addon-fixture-test");
    let manifest = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join(root)
        .join("fixtures/rsi/native-addon/Cargo.toml");
    let mut cargo = Command::new(env!("CARGO"));
    cargo
        .env("CARGO_BUILD_JOBS", "2")
        .args(["build", "--locked", "--manifest-path"])
        .arg(manifest);
    if let Some(feature) = feature {
        target.push(feature);
        cargo.args(["--features", feature]);
    }
    assert!(
        cargo
            .arg("--target-dir")
            .arg(&target)
            .status()
            .unwrap()
            .success()
    );
    target.join("debug").join(format!(
        "{}rsi_fixture_native_addon{}",
        std::env::consts::DLL_PREFIX,
        std::env::consts::DLL_SUFFIX
    ))
}
