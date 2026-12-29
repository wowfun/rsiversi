//! Local atomic JSON Settings provider.

#![deny(unsafe_code)]
#![warn(missing_docs)]
#![allow(clippy::missing_errors_doc)]

use async_trait::async_trait;
use rsi_counters::observe;
use rsi_meta::{ActivationPlan, ConfigValue, MetaError, PluginFactory, PreparedActivation};
#[cfg(any(unix, windows))]
use rsi_settings_protocol::SettingsFile;
use rsi_settings_protocol::{
    Result, SettingsDocument, SettingsError, SettingsProvider, SettingsProviderContract,
    SettingsSection, validate_document, validate_namespace,
};
use serde::{Deserialize, Serialize};
#[cfg(all(test, not(any(unix, windows))))]
use std::fs;
use std::fs::File;
#[cfg(not(windows))]
use std::fs::OpenOptions;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
#[cfg(all(test, unix))]
use std::time::Duration;
#[cfg(any(unix, windows))]
mod writer;

const DEFAULT_MAXIMUM_DOCUMENT_BYTES: usize = 32 * 1024 * 1024;
/// Configuration accepted by [`LocalSettingsFactory`].
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LocalSettingsConfig {
    /// Absolute JSON Settings document path.
    pub path: PathBuf,
    /// Maximum complete encoded document bytes.
    #[serde(default = "default_maximum_document_bytes")]
    pub maximum_document_bytes: usize,
}

fn default_maximum_document_bytes() -> usize {
    DEFAULT_MAXIMUM_DOCUMENT_BYTES
}

impl LocalSettingsConfig {
    fn validate(&self) -> Result<()> {
        if !self.path.is_absolute() {
            return Err(SettingsError::InvalidInput(
                "local Settings path must be absolute".into(),
            ));
        }
        observe!(Budgets);
        if self.maximum_document_bytes == 0
            || self.maximum_document_bytes > DEFAULT_MAXIMUM_DOCUMENT_BYTES
        {
            return Err(SettingsError::InvalidInput(format!(
                "maximum_document_bytes must be within 1..={DEFAULT_MAXIMUM_DOCUMENT_BYTES}"
            )));
        }
        #[cfg(windows)]
        rsi_files_native_fs::resolve_absolute_root_alias(&self.path, true)
            .map_err(|e| SettingsError::InvalidInput(e.to_string()))?;
        require_native_platform()
    }
}

#[derive(Default)]
struct DocumentState {
    initial: Option<SettingsDocument>,
    #[cfg(unix)]
    directory: Option<rsi_files_native_fs::Directory>,
}

struct LocalProvider {
    config: LocalSettingsConfig,
    gate: Arc<tokio::sync::Mutex<DocumentState>>,
}

impl std::fmt::Debug for LocalProvider {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LocalProvider")
            .field("config", &self.config)
            .finish_non_exhaustive()
    }
}

impl LocalProvider {
    async fn open(config: LocalSettingsConfig) -> Result<Self> {
        tokio::task::spawn_blocking(move || {
            let document = read_document(&config)?;
            Ok(Self {
                config,
                gate: Arc::new(tokio::sync::Mutex::new(DocumentState {
                    initial: Some(document),
                    #[cfg(unix)]
                    directory: None,
                })),
            })
        })
        .await
        .map_err(|error| join_error(&error))?
    }

    async fn read(&self, initial: bool) -> Result<SettingsDocument> {
        let mut gate = observe!(Locking, self.gate.clone().lock_owned().await);
        if let Some(document) = gate.initial.take()
            && initial
        {
            return Ok(document);
        }
        let config = self.config.clone();
        tokio::task::spawn_blocking(move || {
            let _gate = gate;
            read_document(&config)
        })
        .await
        .map_err(|error| join_error(&error))?
    }
}

#[async_trait]
impl SettingsProvider for LocalProvider {
    #[cfg(any(unix, windows))]
    fn file(self: Arc<Self>) -> Option<Arc<dyn SettingsFile>> {
        Some(self)
    }

    fn writable(&self) -> bool {
        true
    }

    async fn initial_document(&self) -> Result<SettingsDocument> {
        self.read(true).await
    }

    async fn load(&self) -> Result<SettingsDocument> {
        self.read(false).await
    }

    #[cfg(not(any(unix, windows)))]
    async fn compare_and_set(
        &self,
        _: &str,
        _: Option<SettingsSection>,
        _: Option<SettingsSection>,
    ) -> Result<()> {
        require_native_platform()
    }

    #[cfg(any(unix, windows))]
    async fn compare_and_set(
        &self,
        namespace: &str,
        expected: Option<SettingsSection>,
        replacement: Option<SettingsSection>,
    ) -> Result<()> {
        validate_namespace(namespace)?;
        let config = self.config.clone();
        let namespace = namespace.to_owned();
        let mut gate = observe!(Locking, self.gate.clone().lock_owned().await);
        tokio::task::spawn_blocking(move || {
            gate.initial.take();
            writer::commit(
                &mut gate,
                &config,
                namespace,
                expected.as_ref(),
                replacement,
            )
        })
        .await
        .map_err(|error| {
            SettingsError::OutcomeUnknown(format!("Settings write worker failed: {error}"))
        })?
    }
}

#[cfg(any(unix, windows))]
impl SettingsFile for LocalProvider {
    fn prepare_document(&self) -> Result<&Path> {
        let path = &self.config.path;
        #[cfg(unix)]
        let metadata = std::fs::symlink_metadata(path);
        #[cfg(windows)]
        let metadata = open_document(path).and_then(|file| file.metadata());
        match metadata {
            Ok(info) if info.is_file() => {}
            Ok(_) => {
                return Err(SettingsError::InvalidInput(
                    "Settings document must be a regular file".into(),
                ));
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                writer::create_empty(&self.config)?;
            }
            Err(error) => return Err(SettingsError::Io(error.to_string())),
        }
        Ok(path)
    }
}

/// Ordinary plugin factory for one local Settings provider.
#[derive(Clone, Debug, Default)]
pub struct LocalSettingsFactory;

#[async_trait]
impl PluginFactory for LocalSettingsFactory {
    fn prepare(&self, desired: &ConfigValue) -> rsi_meta::Result<PreparedActivation> {
        observe!(Verification);
        observe!(Serialization);
        let config: LocalSettingsConfig = LocalSettingsConfig::deserialize(desired)
            .map_err(|error| MetaError::InvalidInput(error.to_string()))?;
        config.validate().map_err(|error| match error {
            SettingsError::Unsupported(_) => MetaError::Activation(error.to_string()),
            _ => MetaError::InvalidInput(error.to_string()),
        })?;
        let retained = config.path.as_os_str().len() + size_of::<LocalSettingsConfig>();
        Ok(PreparedActivation::unchanged_with_state(config, retained))
    }

    async fn activate(&self, mut plan: ActivationPlan) -> rsi_meta::Result<()> {
        let config = plan.take_state::<LocalSettingsConfig>()?;
        let provider = LocalProvider::open(config)
            .await
            .map_err(|error| MetaError::Activation(error.to_string()))?;
        let provider: Arc<dyn SettingsProvider> = Arc::new(provider);
        let supply = plan
            .context()
            .provide_local::<SettingsProviderContract>(provider)?;
        plan.defer(
            "withdraw local Settings provider",
            Box::new(move || {
                Box::pin(async move {
                    drop(supply);
                    Ok(())
                })
            }),
        )
    }
}

fn read_document(config: &LocalSettingsConfig) -> Result<SettingsDocument> {
    require_native_platform()?;
    decode_document(open_document(&config.path), config.maximum_document_bytes).map(|(doc, _)| doc)
}

fn decode_document(
    file: std::io::Result<File>,
    maximum: usize,
) -> Result<(SettingsDocument, Vec<u8>)> {
    let bytes = match file.and_then(|file| read_file_bounded(file, maximum)) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Ok((SettingsDocument::new(), Vec::new()));
        }
        Err(error) if error.kind() == std::io::ErrorKind::InvalidData => {
            return Err(SettingsError::Corrupt(error.to_string()));
        }
        Err(error) => return Err(SettingsError::Io(error.to_string())),
    };
    observe!(Verification);
    observe!(Serialization);
    let document: SettingsDocument = serde_json::from_slice(&bytes)
        .map_err(|error| SettingsError::Corrupt(error.to_string()))?;
    validate_document(&document)?;
    Ok((document, bytes))
}

fn open_document(path: &Path) -> std::io::Result<File> {
    #[cfg(unix)]
    let file = {
        use std::os::unix::fs::OpenOptionsExt;
        OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NONBLOCK)
            .open(path)?
    };
    #[cfg(not(any(unix, windows)))]
    let file = File::open(path)?;
    #[cfg(windows)]
    let file = {
        let parent = rsi_files_native_fs::open_absolute_directory_no_follow(
            path.parent()
                .ok_or_else(|| std::io::Error::other("Settings path has no parent"))?,
        )?;
        rsi_files_native_fs::open_relative_file_no_follow(
            &parent,
            Path::new(
                path.file_name()
                    .ok_or_else(|| std::io::Error::other("Settings path has no name"))?,
            ),
        )?
    };
    Ok(file)
}

fn read_file_bounded(file: File, maximum_bytes: usize) -> std::io::Result<Vec<u8>> {
    let metadata = file.metadata()?;
    if !metadata.is_file() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "Settings document must be a regular file",
        ));
    }
    if observe!(Budgets, metadata.len() > maximum_bytes as u64) {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            format!("document exceeds {maximum_bytes} bytes"),
        ));
    }
    let mut bytes = Vec::with_capacity(usize::try_from(metadata.len()).expect("bounded file size"));
    file.take(maximum_bytes as u64 + 1)
        .read_to_end(&mut bytes)?;
    if observe!(Budgets, bytes.len() > maximum_bytes) {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            format!("document exceeds {maximum_bytes} bytes"),
        ));
    }
    Ok(bytes)
}

fn encode_document(
    document: &SettingsDocument,
    mut bytes: Vec<u8>,
    maximum: usize,
) -> Result<Vec<u8>> {
    bytes.clear();
    observe!(Budgets);
    let mut output = DocumentBuffer { bytes, maximum };
    observe!(Serialization);
    serde_json::to_writer_pretty(&mut output, document)
        .map_err(|_| SettingsError::InvalidInput(format!("document exceeds {maximum} bytes")))?;
    Ok(output.bytes)
}

struct DocumentBuffer {
    bytes: Vec<u8>,
    maximum: usize,
}
impl Write for DocumentBuffer {
    fn write(&mut self, input: &[u8]) -> std::io::Result<usize> {
        if input.len() > self.maximum - self.bytes.len() {
            return Err(std::io::Error::other(
                "Settings document exceeds its byte ceiling",
            ));
        }
        let needed = self.bytes.len() + input.len();
        if needed > self.bytes.capacity() {
            let capacity = needed
                .max(self.bytes.capacity().saturating_mul(2))
                .min(self.maximum);
            self.bytes.reserve_exact(capacity - self.bytes.len());
        }
        self.bytes.extend_from_slice(input);
        Ok(input.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

#[cfg(test)]
mod encoding_tests {
    use super::*;
    #[test]
    fn pretty_expansion_stops_before_allocation_and_preserves_the_previous_document() {
        let mut nested = serde_json::json!("value");
        for _ in 0..32 {
            nested = serde_json::json!([nested]);
        }
        let document = SettingsDocument::from([(
            "test".into(),
            serde_json::json!({"items":vec![nested;64]})
                .try_into()
                .unwrap(),
        )]);
        let maximum = 8192;
        assert!(serde_json::to_vec(&document).unwrap().len() < maximum);
        let mut output = DocumentBuffer {
            bytes: Vec::new(),
            maximum,
        };
        assert!(serde_json::to_writer_pretty(&mut output, &document).is_err());
        assert!(output.bytes.len() <= maximum);
        assert!(output.bytes.capacity() <= maximum);
        #[cfg(any(unix, windows))]
        {
            let root = tempfile::tempdir().unwrap();
            let path = root.path().join("state/settings.json");
            rsi_files_native_fs::create_absolute_directory_and_sync_no_follow(
                path.parent().unwrap(),
            )
            .unwrap();
            let previous = br#"{"test":"previous"}"#;
            std::fs::write(&path, previous).unwrap();
            assert!(matches!(
                writer::commit(
                    &mut DocumentState::default(),
                    &LocalSettingsConfig {
                        path: path.clone(),
                        maximum_document_bytes: maximum
                    },
                    "test".into(),
                    Some(&serde_json::json!("previous").try_into().unwrap()),
                    document.get("test").cloned(),
                ),
                Err(SettingsError::InvalidInput(_))
            ));
            assert_eq!(std::fs::read(&path).unwrap(), previous);
        }
    }

    #[test]
    fn encoding_a_smaller_document_reuses_the_comparison_buffer_without_a_stale_tail() {
        let previous = vec![b'x'; 1024];
        let allocation = previous.as_ptr();
        let output = encode_document(&SettingsDocument::new(), previous, 1024).unwrap();
        assert_eq!(allocation, output.as_ptr());
        assert_eq!(output, b"{}");
    }
}

fn join_error(error: &tokio::task::JoinError) -> SettingsError {
    SettingsError::Io(format!("Settings blocking task failed: {error}"))
}

#[cfg(all(test, unix))]
mod publication_tests {
    use super::*;
    #[tokio::test]
    async fn repeated_settings_edits_follow_the_selected_parent_and_preserve_external_edits() {
        let root = tempfile::tempdir().unwrap();
        let parent = root.path().join("cfg");
        let retired = root.path().join("retired");
        let path = parent.join("settings.json");
        let provider = LocalProvider::open(LocalSettingsConfig {
            path: path.clone(),
            maximum_document_bytes: 4096,
        })
        .await
        .unwrap();
        let value = |number: u32| {
            Some(SettingsSection::try_from(serde_json::json!({"value":number})).unwrap())
        };
        provider
            .compare_and_set("test", None, value(1))
            .await
            .unwrap();
        provider
            .compare_and_set("test", value(1), value(2))
            .await
            .unwrap();
        let bytes = std::fs::read(&path).unwrap();
        std::fs::rename(&parent, &retired).unwrap();
        std::fs::create_dir(&parent).unwrap();
        let external = br#"{"test":{"value":7}}"#;
        std::fs::write(&path, external).unwrap();
        assert!(matches!(
            provider.compare_and_set("test", value(2), value(3)).await,
            Err(SettingsError::ConcurrentDocumentChange)
        ));
        assert_eq!(std::fs::read(&path).unwrap(), external);
        provider
            .compare_and_set("test", value(7), value(8))
            .await
            .unwrap();
        assert_eq!(
            provider.load().await.unwrap().get("test"),
            value(8).as_ref()
        );
        assert_eq!(std::fs::read(retired.join("settings.json")).unwrap(), bytes);
    }

    #[tokio::test]
    async fn readback_cannot_overtake_an_abandoned_write_worker() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("settings.json");
        let provider = Arc::new(LocalProvider {
            config: LocalSettingsConfig {
                path: path.clone(),
                maximum_document_bytes: 4096,
            },
            gate: Arc::default(),
        });
        // Hold the native writer lock so the actual CAS worker must wait after dispatch.
        let mut state = DocumentState::default();
        let lock = writer::Writer::acquire(&path, &mut state).unwrap();
        let write = tokio::spawn({
            let provider = provider.clone();
            async move {
                provider
                    .compare_and_set(
                        "target",
                        None,
                        Some(serde_json::json!({"value":1}).try_into().unwrap()),
                    )
                    .await
            }
        });
        while provider.gate.try_lock().is_ok() {
            tokio::task::yield_now().await;
        }
        write.abort();
        assert!(write.await.unwrap_err().is_cancelled());
        let mut read = Box::pin(provider.load());
        assert!(
            tokio::time::timeout(Duration::from_millis(20), read.as_mut())
                .await
                .is_err()
        );
        drop(lock);
        let observed = tokio::time::timeout(Duration::from_secs(2), read)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(observed["target"]["value"], 1);
    }
}

fn require_native_platform() -> Result<()> {
    if cfg!(any(unix, windows)) {
        Ok(())
    } else {
        Err(SettingsError::Unsupported(
            "Settings native filesystem protection is unsupported on this platform".into(),
        ))
    }
}

#[cfg(all(test, not(any(unix, windows))))]
mod unsupported_platform_tests {
    use super::*;

    #[tokio::test]
    async fn refusal_precedes_existing_document_reads_and_missing_writer_lock_creation() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("existing.json");
        fs::write(&path, b"retained").unwrap();
        let config = LocalSettingsConfig {
            path: path.clone(),
            maximum_document_bytes: 1024,
        };
        assert!(matches!(
            read_document(&config),
            Err(SettingsError::Unsupported(_))
        ));
        let provider = LocalProvider {
            config,
            gate: Arc::default(),
        };
        assert!(matches!(
            provider.compare_and_set("test", None, None).await,
            Err(SettingsError::Unsupported(_))
        ));
        assert!(
            LocalSettingsFactory
                .prepare(&serde_json::json!({ "path": path }))
                .is_err()
        );
        assert_eq!(fs::read(path).unwrap(), b"retained");
        assert_eq!(fs::read_dir(root.path()).unwrap().count(), 1);
        assert!(!root.path().join("missing").exists());
    }
}

#[cfg(all(test, any(unix, windows)))]
mod document_tests {
    use super::*;
    use serde_json::json;

    #[tokio::test]
    async fn first_registry_takes_the_admitted_document_once_and_loads_never_replay_it() {
        for load_first in [false, true] {
            let home = tempfile::tempdir().unwrap();
            let path = home.path().join("settings.json");
            std::fs::write(&path, br#"{"test":1}"#).unwrap();
            let provider = LocalProvider::open(LocalSettingsConfig {
                path: path.clone(),
                maximum_document_bytes: 128,
            })
            .await
            .unwrap();
            std::fs::write(&path, br#"{"test":2}"#).unwrap();
            if load_first {
                assert_eq!(*provider.load().await.unwrap()["test"], json!(2));
            } else {
                assert_eq!(
                    *provider.initial_document().await.unwrap()["test"],
                    json!(1)
                );
            }
            assert_eq!(
                *provider.initial_document().await.unwrap()["test"],
                json!(2)
            );
            std::fs::write(&path, b"invalid").unwrap();
            assert!(matches!(
                provider.load().await,
                Err(SettingsError::Corrupt(_))
            ));
        }
    }

    #[tokio::test]
    async fn cas_distinguishes_null_from_removal_across_document_reads() {
        let home = tempfile::tempdir().unwrap();
        let path = home.path().join("state").join("settings.json");
        let provider = LocalProvider::open(LocalSettingsConfig {
            path: path.clone(),
            maximum_document_bytes: 128,
        })
        .await
        .unwrap();
        provider
            .compare_and_set("key", None, Some(json!(null).try_into().unwrap()))
            .await
            .unwrap();
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            "{\n  \"key\": null\n}"
        );
        assert_eq!(
            *provider.initial_document().await.unwrap()["key"],
            json!(null)
        );
        assert_eq!(
            provider.compare_and_set("key", None, None).await,
            Err(SettingsError::ConcurrentDocumentChange)
        );
        provider
            .compare_and_set("key", Some(json!(null).try_into().unwrap()), None)
            .await
            .unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"{}");
    }

    #[tokio::test]
    async fn file_capability_is_lazy_and_never_rewrites_an_existing_document() {
        use rsi_meta::{ResolvedFactory, Runtime, UpdateMode};
        let home = tempfile::tempdir().unwrap();
        let path = home.path().join("config/settings.json");
        let runtime = Runtime::default();
        let ctx = runtime.root();
        let provider = ctx
            .apply(
                ResolvedFactory::linked(
                    "settings.local",
                    "test",
                    UpdateMode::Replayable,
                    Arc::new(LocalSettingsFactory),
                ),
                json!({"path":path}),
            )
            .await
            .unwrap();
        let document = ctx
            .lookup_local::<SettingsProviderContract>()
            .unwrap()
            .file()
            .unwrap();
        assert!(!path.parent().unwrap().exists());
        assert_eq!(document.prepare_document().unwrap(), path);
        assert_eq!(std::fs::read(&path).unwrap(), b"{}");
        std::fs::write(&path, b"{ pending edit").unwrap();
        assert_eq!(document.prepare_document().unwrap(), path);
        assert_eq!(std::fs::read(&path).unwrap(), b"{ pending edit");
        std::fs::remove_file(&path).unwrap();
        std::fs::create_dir(&path).unwrap();
        assert!(document.prepare_document().is_err());
        drop(document);
        assert!(provider.dispose().await.is_clean());
        assert!(ctx.lookup_local::<SettingsProviderContract>().is_none());
        assert!(runtime.shutdown().await.is_clean());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn editing_does_not_follow_a_document_symlink() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("settings.json");
        let provider = LocalProvider::open(LocalSettingsConfig {
            path: path.clone(),
            maximum_document_bytes: 128,
        })
        .await
        .unwrap();
        let other = root.path().join("other");
        std::fs::write(&other, b"{}").unwrap();
        std::os::unix::fs::symlink(&other, &path).unwrap();
        assert!(provider.prepare_document().is_err());
        assert_eq!(std::fs::read_link(&path).unwrap(), other);
    }

    #[tokio::test]
    async fn opening_rejects_invalid_keys_and_oversized_raw_sections() {
        let home = tempfile::tempdir().unwrap();
        let path = home.path().join("settings.json");
        for raw in [
            json!({"bad key":1}),
            json!({"test": "x".repeat(rsi_settings_protocol::MAXIMUM_SETTINGS_SECTION_BYTES)}),
        ] {
            std::fs::write(&path, serde_json::to_vec(&raw).unwrap()).unwrap();
            let result = LocalProvider::open(LocalSettingsConfig {
                path: path.clone(),
                maximum_document_bytes: DEFAULT_MAXIMUM_DOCUMENT_BYTES,
            })
            .await;
            assert!(matches!(result, Err(SettingsError::Corrupt(_))));
        }
    }
}

#[cfg(test)]
mod config_validation_tests {
    use super::*;
    use std::fs;

    #[test]
    fn malformed_configuration_precedes_platform_admission() {
        let root = tempfile::tempdir().unwrap();
        for (path, maximum_document_bytes) in [
            (PathBuf::from("relative.json"), 1024),
            (root.path().join("missing/settings.json"), 0),
            (
                root.path().join("missing/settings.json"),
                DEFAULT_MAXIMUM_DOCUMENT_BYTES + 1,
            ),
        ] {
            assert!(matches!(
                LocalSettingsConfig {
                    path,
                    maximum_document_bytes
                }
                .validate(),
                Err(SettingsError::InvalidInput(_))
            ));
        }
        assert_eq!(fs::read_dir(root.path()).unwrap().count(), 0);
    }

    #[test]
    fn valid_configuration_checks_platform_without_filesystem_effects() {
        let root = tempfile::tempdir().unwrap();
        let result = LocalSettingsConfig {
            path: root.path().join("missing/settings.json"),
            maximum_document_bytes: 1024,
        }
        .validate();
        if cfg!(any(unix, windows)) {
            result.unwrap();
        } else {
            assert!(matches!(result, Err(SettingsError::Unsupported(_))));
        }
        assert_eq!(fs::read_dir(root.path()).unwrap().count(), 0);
    }
}

#[cfg(test)]
mod factory_preparation_tests {
    use super::*;

    #[cfg(any(unix, windows))]
    #[tokio::test]
    async fn local_settings_retains_one_desired_document_and_its_typed_state() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("missing/settings.json");
        let config = serde_json::json!({"path":path, "maximum_document_bytes":1024});
        let expected = "settings".len()
            + "1".len()
            + serde_json::to_vec(&config).unwrap().len()
            + size_of::<LocalSettingsConfig>()
            + path.as_os_str().len();
        let runtime = rsi_meta::Runtime::default();
        let proof = runtime
            .prepare(
                rsi_meta::ResolvedFactory::linked(
                    "settings",
                    "1",
                    rsi_meta::UpdateMode::Replayable,
                    std::sync::Arc::new(LocalSettingsFactory),
                ),
                config,
            )
            .unwrap();
        let held = runtime.resource_snapshot().retained_plugin_bytes.current;
        drop(proof);
        assert_eq!(runtime.resource_snapshot().retained_plugin_bytes.current, 0);
        assert!(runtime.shutdown().await.is_complete());
        assert_eq!(std::fs::read_dir(root.path()).unwrap().count(), 0);
        assert_eq!(held, expected);
    }

    #[test]
    fn preparation_distinguishes_invalid_input_from_unavailable_native_capability() {
        let root = tempfile::tempdir().unwrap();
        assert!(matches!(
            LocalSettingsFactory.prepare(&serde_json::json!({"path":"relative.json"})),
            Err(MetaError::InvalidInput(_))
        ));
        let result = LocalSettingsFactory.prepare(&serde_json::json!({"path":root.path().join("missing/settings.json"),"maximum_document_bytes":1024}));
        if cfg!(any(unix, windows)) {
            result.unwrap();
        } else {
            assert!(matches!(result, Err(MetaError::Activation(_))));
        }
        assert_eq!(std::fs::read_dir(root.path()).unwrap().count(), 0);
    }
}

#[cfg(all(test, windows))]
mod windows_tests {
    use super::*;
    #[tokio::test]
    async fn native_settings_cas_preserves_unloaded_namespaces_and_reopens() {
        let temp = tempfile::tempdir().unwrap();
        let directory = temp.path().join("private");
        rsi_files_native_fs::create_absolute_directory_and_sync_no_follow(&directory).unwrap();
        let config = LocalSettingsConfig {
            path: directory.join("settings.json"),
            maximum_document_bytes: 4096,
        };
        let provider = LocalProvider {
            config: config.clone(),
            gate: Arc::default(),
        };
        provider
            .compare_and_set(
                "first",
                None,
                Some(serde_json::json!({"value":1}).try_into().unwrap()),
            )
            .await
            .unwrap();
        provider
            .compare_and_set(
                "second",
                None,
                Some(serde_json::json!({"value":2}).try_into().unwrap()),
            )
            .await
            .unwrap();
        assert!(matches!(
            provider
                .compare_and_set(
                    "first",
                    None,
                    Some(serde_json::json!({}).try_into().unwrap())
                )
                .await,
            Err(SettingsError::ConcurrentDocumentChange)
        ));
        let reopened = LocalProvider {
            config,
            gate: Arc::default(),
        }
        .load()
        .await
        .unwrap();
        assert_eq!(*reopened["first"], serde_json::json!({"value":1}));
        assert_eq!(*reopened["second"], serde_json::json!({"value":2}));
        assert_eq!(std::fs::read_dir(directory).unwrap().count(), 3);
    }
    #[tokio::test]
    async fn native_settings_replaces_an_existing_inherited_file() {
        let temp = tempfile::tempdir().unwrap();
        let directory = temp.path().join("private");
        rsi_files_native_fs::create_absolute_directory_and_sync_no_follow(&directory).unwrap();
        let path = directory.join("settings.json");
        std::fs::write(&path, br#"{"other":{"keep":true}}"#).unwrap();
        let provider = LocalProvider {
            gate: Arc::default(),
            config: LocalSettingsConfig {
                path,
                maximum_document_bytes: 4096,
            },
        };
        provider
            .compare_and_set(
                "rsi.client",
                None,
                Some(
                    serde_json::json!({"appearance":{"theme":"light"}})
                        .try_into()
                        .unwrap(),
                ),
            )
            .await
            .unwrap();
        let document = provider.load().await.unwrap();
        assert_eq!(*document["other"], serde_json::json!({"keep":true}));
        assert_eq!(document["rsi.client"]["appearance"]["theme"], "light");
    }
    #[tokio::test]
    async fn native_settings_writes_refuse_unprotected_parent_before_creating_lock() {
        let temp = tempfile::tempdir().unwrap();
        let config = LocalSettingsConfig {
            path: temp.path().join("settings.json"),
            maximum_document_bytes: 4096,
        };
        let provider = LocalProvider {
            config,
            gate: Arc::default(),
        };
        assert!(
            provider
                .compare_and_set(
                    "first",
                    None,
                    Some(serde_json::json!({}).try_into().unwrap())
                )
                .await
                .is_err()
        );
        assert_eq!(std::fs::read_dir(temp.path()).unwrap().count(), 0);
    }
}
