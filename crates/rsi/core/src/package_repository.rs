//! Bounded repository transport. Authentication and publication stay in rsi-packages.
use crate::LaunchRepository;
use rsi_packages::{
    InstallSource, Manifest, PackageStore, Provenance, Resolution, SignedRepository,
    VerifiedRepository,
};
use sha2::{Digest as _, Sha256};
use std::{
    collections::BTreeMap,
    io::Write as _,
    path::Path,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

mod market;

pub use market::PackageMarketFactory;

fn error(value: impl std::fmt::Display) -> crate::RsiError {
    crate::RsiError::Boot(format!("plugin: {value}"))
}

#[derive(Debug, thiserror::Error)]
enum DownloadError {
    #[error("{0}")]
    Invalid(String),
    #[error("repository returned HTTP {0}")]
    Http(reqwest::StatusCode),
    #[error(transparent)]
    Network(#[from] reqwest::Error),
    #[error(transparent)]
    Storage(#[from] std::io::Error),
    #[error(transparent)]
    Admission(#[from] rsi_packages::Error),
}

type Result<T> = std::result::Result<T, DownloadError>;

fn invalid(value: impl std::fmt::Display) -> DownloadError {
    DownloadError::Invalid(value.to_string())
}

pub(crate) fn validate(source: &LaunchRepository) -> crate::Result<()> {
    rsi_counters::observe!(Verification);
    crate::ApplicationProfileId::new(&source.name).map_err(error)?;
    if source.url.is_empty()
        || rsi_counters::observe!(Budgets, source.url.len() > 2048)
        || source.public_key.len() != 64
        || !source
            .public_key
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    {
        return Err(error("invalid repository URL or public key"));
    }
    Ok(())
}

fn root(value: &str) -> Result<reqwest::Url> {
    let mut url = reqwest::Url::parse(value).map_err(invalid)?;
    let loopback = url
        .host_str()
        .is_some_and(|host| matches!(host, "127.0.0.1" | "[::1]" | "::1" | "localhost"));
    if !(url.scheme() == "https" || (url.scheme() == "http" && loopback))
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return Err(invalid(
            "repository requires HTTPS (or loopback HTTP), without credentials, query or fragment",
        ));
    }
    if !url.path().ends_with('/') {
        let path = format!("{}/", url.path());
        url.set_path(&path);
    }
    Ok(url)
}
fn child(base: &reqwest::Url, path: &str) -> Result<reqwest::Url> {
    let mut url = base.clone();
    url.path_segments_mut()
        .map_err(|()| invalid("repository URL cannot contain path segments"))?
        .pop_if_empty()
        .extend(path.split('/'));
    Ok(url)
}
async fn receive(
    client: &reqwest::Client,
    url: reqwest::Url,
    limit: u64,
    mut consume: impl FnMut(&[u8]) -> std::io::Result<()>,
) -> Result<u64> {
    let mut response = client.get(url).send().await?;
    if response.status() != reqwest::StatusCode::OK {
        return Err(DownloadError::Http(response.status()));
    }
    if response
        .content_length()
        .is_some_and(|length| rsi_counters::observe!(Budgets, length > limit))
    {
        return Err(invalid("download exceeds declared length"));
    }
    let mut total = 0_u64;
    while let Some(chunk) = response.chunk().await? {
        total += chunk.len() as u64;
        rsi_counters::observe!(Budgets);
        if total > limit {
            return Err(invalid("download exceeds declared length"));
        }
        consume(&chunk)?;
    }
    Ok(total)
}

async fn document(client: &reqwest::Client, url: reqwest::Url, limit: usize) -> Result<Vec<u8>> {
    let mut bytes = Vec::new();
    receive(client, url, limit as u64, |chunk| bytes.write_all(chunk)).await?;
    Ok(bytes)
}

/// Uses the configured repository or the release's compiled authority.
pub fn configured(
    value: Option<crate::LaunchRepository>,
) -> crate::Result<crate::LaunchRepository> {
    value.or_else(|| Some(crate::LaunchRepository {
        name: option_env!("RSI_PACKAGE_REPOSITORY_NAME")?.into(),
        url: option_env!("RSI_PACKAGE_REPOSITORY_URL")?.into(),
        public_key: option_env!("RSI_PACKAGE_REPOSITORY_KEY")?.into(),
    })).ok_or_else(|| error("this build has no release repository identity; configure [repository] in rsi.toml or use plugin install --local DIR"))
}
/// Selects a mirror of the compiled authority for core upgrades.
#[cfg(any(target_os = "linux", windows))]
pub fn configured_core(
    value: Option<crate::LaunchRepository>,
) -> crate::Result<crate::LaunchRepository> {
    core_repository(configured(None).ok(), value)
}
#[cfg(any(target_os = "linux", windows, test))]
fn core_repository(
    pinned: Option<crate::LaunchRepository>,
    configured: Option<crate::LaunchRepository>,
) -> crate::Result<crate::LaunchRepository> {
    let pinned = pinned.ok_or_else(|| {
        error("this build has no pinned core repository; use rsi core upgrade --local DIRECTORY")
    })?;
    if let Some(configured) = configured {
        if configured.name != pinned.name || configured.public_key != pinned.public_key {
            return Err(error(
                "core upgrade repository must retain the compiled name and public key",
            ));
        }
        Ok(configured)
    } else {
        Ok(pinned)
    }
}
/// Downloads and atomically selects the signed package closure for a native command.
pub async fn install(
    store: &PackageStore,
    temporary_root: &Path,
    repository: LaunchRepository,
    names: Vec<String>,
    interfaces: &[rsi_packages::Interface],
    target: &str,
) -> crate::Result<Resolution> {
    install_with_policy(
        store,
        temporary_root,
        repository,
        names,
        interfaces,
        target,
        |_| Ok(()),
    )
    .await
    .map(|(resolution, _)| resolution)
}

/// Downloads and installs packages from a signed repository after applying
/// `admit_manifest` to every authenticated manifest **before** downloading
/// payload bytes or mutating `resolution.json`. Returns both the updated
/// resolution and the exact admitted manifest digests by package name.
pub async fn install_with_policy(
    store: &PackageStore,
    temporary_root: &Path,
    repository: LaunchRepository,
    mut names: Vec<String>,
    interfaces: &[rsi_packages::Interface],
    target: &str,
    admit_manifest: impl Fn(&Manifest) -> std::result::Result<(), String>,
) -> crate::Result<(Resolution, BTreeMap<String, String>)> {
    let (catalog, resolution) = Catalog::open(store, repository).await.map_err(error)?;
    if names.iter().any(|name| name == "desktop")
        && !names.iter().any(|name| name == "web")
        && !resolution.packages.contains_key("web")
    {
        names.push("web".into());
    }
    let closure = catalog
        .resolve(names, interfaces, target, &admit_manifest)
        .await
        .map_err(error)?;
    let admitted_digests: BTreeMap<String, String> = closure
        .iter()
        .map(|(name, manifest)| (name.clone(), manifest.digest.clone()))
        .collect();
    let files = catalog
        .download(temporary_root, closure)
        .await
        .map_err(error)?;
    let published = store
        .install(&files.sources, &[catalog.verified], interfaces, target)
        .map_err(error)?;
    Ok((published, admitted_digests))
}

struct Catalog {
    source: LaunchRepository,
    base: reqwest::Url,
    client: reqwest::Client,
    verified: VerifiedRepository,
}

/// Keep the exact signed manifests and payload locations across a review.
struct ResolvedManifest {
    digest: String,
    path: String,
    bytes: Vec<u8>,
    files: Vec<rsi_packages::FileRecord>,
}

type Closure = BTreeMap<String, ResolvedManifest>;

struct Download {
    sources: Vec<InstallSource>,
    #[cfg(windows)]
    _private: rsi_files_native_fs::Directory,
    _staging: tempfile::TempDir,
}

fn now() -> Result<u64> {
    Ok(SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(invalid)?
        .as_secs())
}

impl Catalog {
    async fn open(store: &PackageStore, source: LaunchRepository) -> Result<(Self, Resolution)> {
        let base = root(&source.url)?;
        let mut key = [0; 32];
        hex::decode_to_slice(&source.public_key, &mut key).map_err(invalid)?;
        let client = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(Duration::from_secs(15))
            .read_timeout(Duration::from_secs(90))
            .timeout(Duration::from_mins(30))
            .build()?;
        let encoded = document(
            &client,
            child(&base, "repository.json")?,
            rsi_packages::MAX_DOCUMENT * 2 + 256,
        )
        .await?;
        rsi_counters::observe!(Serialization);
        let signed: SignedRepository = serde_json::from_slice(&encoded).map_err(invalid)?;
        let (verified, resolution) =
            store.accept_repository(&signed, &key, &source.name, now()?)?;
        Ok((
            Self {
                source,
                base,
                client,
                verified,
            },
            resolution,
        ))
    }

    fn selection(&self, name: &str, target: &str) -> Option<&rsi_packages::RepositoryTarget> {
        self.verified
            .repository()
            .packages
            .get(name)
            .and_then(|targets| targets.get(target).or_else(|| targets.get("portable")))
    }

    async fn resolve(
        &self,
        names: Vec<String>,
        interfaces: &[rsi_packages::Interface],
        target: &str,
        admit_manifest: &impl Fn(&Manifest) -> std::result::Result<(), String>,
    ) -> Result<Closure> {
        let mut pending: Vec<_> = names
            .into_iter()
            .map(|name| (name, None::<String>))
            .collect();
        let mut closure = Closure::new();
        let mut total = 0_u64;
        while let Some((name, required)) = pending.pop() {
            let selection = self
                .selection(&name, target)
                .ok_or_else(|| invalid(format!("repository has no {name} package for {target}")))?;
            if required.is_some_and(|digest| {
                rsi_counters::observe!(Verification, digest != selection.digest)
            }) {
                return Err(invalid(format!(
                    "repository dependency {name} does not match its exact digest"
                )));
            }
            if closure.contains_key(&name) {
                continue;
            }
            let bytes = document(
                &self.client,
                child(&self.base, &selection.manifest)?,
                rsi_packages::MAX_DOCUMENT,
            )
            .await?;
            rsi_counters::observe!(Verification);
            if hex::encode(rsi_counters::observe!(Hashing, Sha256::digest(&bytes)))
                != selection.digest
            {
                return Err(rsi_packages::Error::Digest.into());
            }
            let manifest = Manifest::parse(&bytes)?;
            if manifest.name != name || (manifest.target != "portable" && manifest.target != target)
            {
                return Err(invalid(
                    "manifest name or target differs from repository selection",
                ));
            }
            manifest.admit_interfaces(interfaces)?;
            admit_manifest(&manifest).map_err(invalid)?;
            total += manifest.files.iter().map(|file| file.bytes).sum::<u64>();
            rsi_counters::observe!(Budgets);
            if total > rsi_packages::MAX_STORE_BYTES {
                return Err(invalid(format!(
                    "download transaction exceeds {} bytes",
                    rsi_packages::MAX_STORE_BYTES
                )));
            }
            pending.extend(
                manifest
                    .dependencies
                    .into_iter()
                    .map(|dep| (dep.name, Some(dep.digest))),
            );
            closure.insert(
                name,
                ResolvedManifest {
                    digest: selection.digest.clone(),
                    path: selection.manifest.clone(),
                    bytes,
                    files: manifest.files,
                },
            );
        }
        Ok(closure)
    }

    async fn download(&self, temporary_root: &Path, closure: Closure) -> Result<Download> {
        let receipt = self.verified.receipt();
        let mut sources = Vec::with_capacity(closure.len());
        std::fs::create_dir_all(temporary_root)?;
        let staging = tempfile::tempdir_in(rsi_workspace_protocol::canonical_native_path(
            temporary_root.canonicalize()?,
        ))?;
        #[cfg(windows)]
        let _private =
            rsi_files_native_fs::set_private_directory_permissions_no_follow(staging.path())?;
        for (name, manifest) in closure {
            let directory = staging.path().join(name);
            self.download_files(&directory, &manifest.path, &manifest.files)
                .await?;
            sources.push(InstallSource {
                directory,
                manifest: manifest.bytes,
                provenance: Provenance::Signed {
                    repository: receipt.repository.clone(),
                    sequence: receipt.sequence,
                    payload: receipt.digest.clone(),
                },
            });
        }
        Ok(Download {
            sources,
            #[cfg(windows)]
            _private,
            _staging: staging,
        })
    }

    async fn download_files(
        &self,
        directory: &Path,
        path: &str,
        files: &[rsi_packages::FileRecord],
    ) -> Result<()> {
        std::fs::create_dir(directory)?;
        let prefix = path.rsplit_once('/').map_or("", |(parent, _)| parent);
        for file in files {
            let destination = directory.join(&file.path);
            if let Some(parent) = destination.parent() {
                std::fs::create_dir_all(parent)?;
            }
            let mut output = std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(destination)?;
            let url = if prefix.is_empty() {
                child(&self.base, &file.path)?
            } else {
                child(&self.base, &format!("{prefix}/{}", file.path))?
            };
            rsi_counters::observe!(Hashing);
            let mut hash = Sha256::new();
            let bytes = receive(&self.client, url, file.bytes, |chunk| {
                hash.update(chunk);
                output.write_all(chunk)
            })
            .await?;
            if bytes != file.bytes
                || rsi_counters::observe!(Verification, hex::encode(hash.finalize()) != file.digest)
            {
                return Err(rsi_packages::Error::Digest.into());
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ring::signature::KeyPair as _;
    use std::collections::BTreeMap;
    use std::sync::{Arc, Mutex};
    #[tokio::test]
    async fn desktop_download_adds_missing_web_and_preserves_an_installed_web() {
        let key = ring::signature::Ed25519KeyPair::from_seed_unchecked(&[8; 32]).unwrap();
        let content = b"format = 1\n".to_vec();
        let mut packages = serde_json::Map::new();
        let mut routes = BTreeMap::new();
        for name in ["desktop", "web"] {
            let manifest = serde_json::to_vec(&serde_json::json!({
                "format":2,"name":name,"version":"1","target":"portable","dependencies":[],"requires":[],
                "files":[{"path":"profile.toml","bytes":content.len(),"digest":hex::encode(Sha256::digest(&content)),"executable":false}],
                "exports":{"main":{"kind":"application_profile","path":"profile.toml"}}
            })).unwrap();
            packages.insert(name.into(), serde_json::json!({"portable":{"manifest":format!("{name}/package.json"),"digest":hex::encode(Sha256::digest(&manifest))}}));
            routes.insert(format!("/{name}/package.json"), manifest);
            routes.insert(format!("/{name}/profile.toml"), content.clone());
        }
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_secs();
        let payload = serde_json::to_vec(&serde_json::json!({"format":1,"name":"fixture","sequence":1,"issued":now,"expires":now+3600,"packages":packages})).unwrap();
        routes.insert(
            "/repository.json".into(),
            serde_json::to_vec(&SignedRepository {
                payload: hex::encode(&payload),
                signature: hex::encode(key.sign(&payload).as_ref()),
            })
            .unwrap(),
        );
        let routes = Arc::new(Mutex::new(routes));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let responses = routes.clone();
        let server = tokio::spawn(async move {
            let app = axum::Router::new().fallback(move |uri: axum::http::Uri| {
                let responses = responses.clone();
                async move {
                    responses
                        .lock()
                        .unwrap()
                        .get(uri.path())
                        .cloned()
                        .map_or((axum::http::StatusCode::NOT_FOUND, Vec::new()), |bytes| {
                            (axum::http::StatusCode::OK, bytes)
                        })
                }
            });
            axum::serve(listener, app).await.unwrap();
        });
        let repository = crate::LaunchRepository {
            name: "fixture".into(),
            url: format!("http://{address}/"),
            public_key: hex::encode(key.public_key()),
        };
        let home = tempfile::tempdir_in(rsi_workspace_protocol::canonical_native_path(
            std::env::temp_dir().canonicalize().unwrap(),
        ))
        .unwrap();
        let store = PackageStore::open(&home.path().join("packages")).unwrap();
        let first = install(
            &store,
            home.path(),
            repository.clone(),
            vec!["desktop".into()],
            &[],
            "windows-x86_64",
        )
        .await
        .unwrap();
        assert!(first.packages.contains_key("desktop"));
        assert!(first.packages.contains_key("web"));
        routes.lock().unwrap().remove("/web/package.json");
        let next = install(
            &store,
            home.path(),
            repository.clone(),
            vec!["desktop".into()],
            &[],
            "windows-x86_64",
        )
        .await
        .unwrap();
        assert_eq!(next.packages["web"], first.packages["web"]);
        assert!(
            install(
                &store,
                home.path(),
                repository,
                vec!["desktop".into(), "web".into()],
                &[],
                "windows-x86_64"
            )
            .await
            .is_err()
        );
        assert_eq!(store.resolution().unwrap().packages, next.packages);
        server.abort();
        let _ = server.await;
    }
    #[test]
    fn core_repository_accepts_only_compiled_identity_or_its_mirror() {
        let repository = |name: &str, key: &str, url: &str| crate::LaunchRepository {
            name: name.into(),
            public_key: key.into(),
            url: url.into(),
        };
        assert!(
            core_repository(None, Some(repository("custom", "b", "https://example.com"))).is_err()
        );
        assert!(
            core_repository(
                Some(repository("release", "a", "https://example.com")),
                Some(repository("custom", "b", "https://example.com"))
            )
            .is_err()
        );
        assert_eq!(
            core_repository(
                Some(repository("release", "a", "https://example.com")),
                Some(repository("release", "a", "https://mirror.example.com"))
            )
            .unwrap()
            .url,
            "https://mirror.example.com"
        );
    }
    #[test]
    fn repository_transport_policy_and_segment_encoding() {
        for input in [
            "http://example.com/",
            "https://user@example.com/",
            "https://example.com/?key=x",
            "https://example.com/#fragment",
            "file:///tmp/repo",
        ] {
            assert!(root(input).is_err(), "{input}");
        }
        let base = root("http://127.0.0.1:4000/repo").unwrap();
        assert_eq!(
            child(&base, "web/a#b%20.json").unwrap().as_str(),
            "http://127.0.0.1:4000/repo/web/a%23b%2520.json"
        );
    }

    #[tokio::test]
    #[allow(clippy::too_many_lines)] // One retained trust receipt is exercised through tamper, rollback and expiry.
    async fn signed_download_publishes_exact_bytes_and_refuses_tamper_and_rollback() {
        let key = ring::signature::Ed25519KeyPair::from_seed_unchecked(&[7; 32]).unwrap();
        let content = b"format = 1\n".to_vec();
        let manifest = serde_json::to_vec(&serde_json::json!({
            "format": 2, "name": "fixture", "version": "1", "target": "portable",
            "dependencies": [], "requires": [],
            "files": [{"path":"profile.toml","bytes":content.len(),"digest":hex::encode(Sha256::digest(&content)),"executable":false}],
            "exports":{"main":{"kind":"application_profile","path":"profile.toml"}}
        })).unwrap();
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_secs();
        let signed = |sequence| {
            let payload = serde_json::to_vec(&serde_json::json!({
                "format":1,"name":"fixture","sequence":sequence,"issued":now,"expires":now+3600,
                "packages":{"fixture":{"portable":{
                    "manifest":"fixture/package.json","digest":hex::encode(Sha256::digest(&manifest))
                }}}
            })).unwrap();
            serde_json::to_vec(&SignedRepository {
                payload: hex::encode(&payload),
                signature: hex::encode(key.sign(&payload).as_ref()),
            })
            .unwrap()
        };
        let responses = Arc::new(Mutex::new(BTreeMap::from([
            ("/repository.json".to_owned(), signed(2)),
            ("/fixture/package.json".to_owned(), manifest.clone()),
            ("/fixture/profile.toml".to_owned(), content.clone()),
        ])));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server_responses = responses.clone();
        let server = tokio::spawn(async move {
            let app = axum::Router::new().fallback(move |uri: axum::http::Uri| {
                let responses = server_responses.clone();
                async move {
                    responses
                        .lock()
                        .unwrap()
                        .get(uri.path())
                        .cloned()
                        .map_or((axum::http::StatusCode::NOT_FOUND, Vec::new()), |bytes| {
                            (axum::http::StatusCode::OK, bytes)
                        })
                }
            });
            axum::serve(listener, app).await.unwrap();
        });
        let configuration = crate::LaunchRepository {
            name: "fixture".into(),
            url: format!("http://{address}/"),
            public_key: hex::encode(key.public_key()),
        };
        let home = tempfile::tempdir_in(rsi_workspace_protocol::canonical_native_path(
            std::env::temp_dir().canonicalize().unwrap(),
        ))
        .unwrap();
        let store = PackageStore::open(&home.path().join("packages")).unwrap();
        let scratch = home.path().join("selected-scratch");
        let first = install(
            &store,
            &scratch,
            configuration.clone(),
            vec!["fixture".into()],
            &[],
            "windows-x86_64",
        )
        .await
        .unwrap();
        assert!(scratch.is_dir());
        assert_eq!(
            std::fs::read_dir(&scratch).unwrap().count(),
            0,
            "staging must be cleaned after publication"
        );
        let lease = store.acquire("fixture").unwrap();
        assert_eq!(
            std::fs::read(
                lease
                    .export("main", rsi_packages::ExportKind::ApplicationProfile)
                    .unwrap()
            )
            .unwrap(),
            content
        );
        assert!(matches!(
            &first.packages["fixture"].provenance,
            Provenance::Signed { sequence: 2, .. }
        ));
        responses
            .lock()
            .unwrap()
            .insert("/repository.json".into(), signed(3));
        responses
            .lock()
            .unwrap()
            .insert("/fixture/profile.toml".into(), b"tamper".to_vec());
        assert!(
            install(
                &store,
                &scratch,
                configuration.clone(),
                vec!["fixture".into()],
                &[],
                "windows-x86_64"
            )
            .await
            .is_err()
        );
        assert_eq!(store.resolution().unwrap().packages, first.packages);
        assert_eq!(store.resolution().unwrap().trust["fixture"].sequence, 3);
        responses
            .lock()
            .unwrap()
            .insert("/repository.json".into(), signed(2));
        let failure = install(
            &store,
            &scratch,
            configuration.clone(),
            vec!["fixture".into()],
            &[],
            "windows-x86_64",
        )
        .await
        .unwrap_err();
        assert!(failure.to_string().contains("rollback"));
        let mut invalid_signature: SignedRepository = serde_json::from_slice(&signed(4)).unwrap();
        let changed = u8::from_str_radix(&invalid_signature.signature[..2], 16).unwrap() ^ 1;
        invalid_signature
            .signature
            .replace_range(0..2, &format!("{changed:02x}"));
        responses.lock().unwrap().insert(
            "/repository.json".into(),
            serde_json::to_vec(&invalid_signature).unwrap(),
        );
        assert!(
            install(
                &store,
                &scratch,
                configuration.clone(),
                vec!["fixture".into()],
                &[],
                "windows-x86_64"
            )
            .await
            .is_err()
        );
        assert_eq!(store.resolution().unwrap().trust["fixture"].sequence, 3);
        // Policy refusal on an authenticated manifest aborts BEFORE payload download
        // or changing `resolution.json`.
        responses
            .lock()
            .unwrap()
            .insert("/repository.json".into(), signed(4));
        responses.lock().unwrap().remove("/fixture/profile.toml");
        let before_refusal = store.resolution().unwrap().packages;
        let refused = install_with_policy(
            &store,
            &scratch,
            configuration,
            vec!["fixture".into()],
            &[],
            "windows-x86_64",
            |_| Err("policy refused downgrade".into()),
        )
        .await
        .unwrap_err();
        assert!(refused.to_string().contains("policy refused downgrade"));
        assert_eq!(
            store.resolution().unwrap().packages,
            before_refusal,
            "refused manifest must leave existing package selection untouched"
        );
        assert_eq!(
            store.resolution().unwrap().trust["fixture"].sequence,
            4,
            "anti-rollback receipt still advances independently of refused selection"
        );
        server.abort();
        let _ = server.await;
    }
}
