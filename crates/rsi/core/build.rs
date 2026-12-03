use sha2::{Digest, Sha256};

#[path = "src/composition/preset_assets.rs"]
mod preset_assets;

fn main() {
    println!("cargo:rerun-if-changed=presets");
    println!("cargo:rerun-if-changed=src/composition/preset_assets.rs");
    let mut digest = Sha256::new();
    digest.update(b"rsi-standard-agent-preset-v2\0");
    for (name, profile, metadata) in preset_assets::SHIPPED_PRESETS {
        for bytes in [name.as_bytes(), *profile, *metadata] {
            digest.update((bytes.len() as u64).to_le_bytes());
            digest.update(bytes);
        }
    }
    println!(
        "cargo:rustc-env=RSI_SHIPPED_PRESET_REVISION={:x}",
        digest.finalize()
    );
}
