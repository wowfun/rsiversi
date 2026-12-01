use rsi_api_http::HttpAssetsContract;
use rsi_host::{HostBuilder, Profile, ProfileEntry};
use rsi_meta::UpdateMode;
use rsi_web_assets::{VerifiedWebAssetsFactory, WebAssetControlContract, WebAssetsFactory};
use std::{path::PathBuf, sync::Arc};

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Document {
    files: Vec<String>,
    trusted_inline_styles: bool,
}

#[tokio::main]
#[allow(clippy::too_many_lines)]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut arguments = std::env::args_os().skip(1);
    let directory = PathBuf::from(
        arguments
            .next()
            .ok_or("expected absolute bundle directory")?,
    );
    let family = match arguments.next() {
        Some(flag) if flag == "--write-pairing" => Some(
            arguments
                .next()
                .ok_or("missing family")?
                .into_string()
                .map_err(|_| "family must be UTF-8")?,
        ),
        Some(_) => return Err("unknown option".into()),
        None => None,
    };
    let bridge = if family.is_some() {
        Some(
            serde_json::from_str::<rsi_api_protocol::ProtocolDescriptor>(
                &arguments
                    .next()
                    .ok_or("missing built Desktop bridge descriptor JSON")?
                    .into_string()
                    .map_err(|_| "descriptor must be UTF-8")?,
            )?,
        )
    } else {
        None
    };
    let document = match arguments.next() {
        Some(flag) if flag == "--document" || flag == "--application-document" => {
            use std::io::Read as _;
            let mut bytes = Vec::new();
            std::fs::File::open(PathBuf::from(
                arguments.next().ok_or("missing document JSON path")?,
            ))?
            .take(32 * 1024 + 1)
            .read_to_end(&mut bytes)?;
            if bytes.len() > 32 * 1024 {
                return Err("document JSON exceeds 32 KiB".into());
            }
            Some((
                serde_json::from_slice::<Document>(&bytes)?,
                flag == "--application-document",
            ))
        }
        Some(_) => return Err("unknown option".into()),
        None => None,
    };
    if !directory.is_absolute() || arguments.next().is_some() {
        return Err("expected one absolute bundle directory".into());
    }
    let paired = family.is_some();
    if let Some(family) = family {
        let bridge = bridge.expect("producer descriptor");
        let receipt = match document {
            Some((document, true)) => rsi_web_assets::application_document_receipt(
                &directory,
                &family,
                bridge,
                document.files,
                document.trusted_inline_styles,
            ),
            document => rsi_web_assets::pairing_receipt_with_document(
                &directory,
                &family,
                bridge,
                document.map(|(d, _)| (d.files, d.trusted_inline_styles)),
            ),
        }?;
        std::fs::write(directory.join("rsi-build.json"), receipt)?;
    }
    let mut host = HostBuilder::without_paths("bundle-check");
    host.register_local_contract::<HttpAssetsContract>()?;
    host.register_local_contract::<WebAssetControlContract>()?;
    host.register_linked(
        "assets",
        "1",
        UpdateMode::RestartRequired,
        if paired {
            Arc::new(VerifiedWebAssetsFactory)
        } else {
            Arc::new(WebAssetsFactory)
        },
    )?;
    let running = host
        .build()?
        .start(Profile::new(vec![ProfileEntry::new(
            "assets",
            "assets",
            serde_json::json!({"directory": directory}),
        )]))
        .await?;
    let bytes = running
        .lookup_local::<WebAssetControlContract>()
        .ok_or("asset control missing")?
        .retained_bytes();
    if !running.shutdown().await.is_clean() {
        return Err("bundle preflight cleanup failed".into());
    }
    println!(
        "{}",
        serde_json::json!({"event":"web-assets-admitted", "bytes":bytes})
    );
    Ok(())
}
