use sha2::{Digest, Sha256};

#[path = "src/composition/manifest.rs"]
mod manifest;

fn main() {
    println!("cargo:rerun-if-changed=presets");
    println!("cargo:rerun-if-changed=src/composition/manifest.rs");
    let target_linux = std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("linux");
    let mut digest = Sha256::new();
    digest.update(b"rsi-standard-agent-preset-v2\0");
    digest.update(manifest::BuildEdition::CURRENT.as_str().as_bytes());
    digest.update(b"\0");
    for preset in manifest::shipped_presets_for(target_linux) {
        for bytes in [preset.id.as_bytes(), preset.profile, preset.metadata] {
            digest.update((bytes.len() as u64).to_le_bytes());
            digest.update(bytes);
        }
    }
    println!(
        "cargo:rustc-env=RSI_SHIPPED_PRESET_REVISION={:x}",
        digest.finalize()
    );
}
