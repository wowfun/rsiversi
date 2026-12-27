use super::{ProfileError, ProfileLimits, Result};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// Bounded immutable UTF-8 source documents, independent of native files.
#[derive(Clone, PartialEq)]
pub struct ProfileBundle {
    root: String,
    sources: Arc<BundleSources>,
}

#[derive(Default, PartialEq)]
struct BundleSources {
    documents: BTreeMap<String, Box<str>>,
    total_bytes: usize,
    longest_document: usize,
    longest_id: usize,
}

impl std::fmt::Debug for ProfileBundle {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("ProfileBundle")
            .field("root", &self.root)
            .field("documents", &self.sources.documents.keys())
            .finish_non_exhaustive()
    }
}

impl ProfileBundle {
    /// Validates every retained identity and document before publishing a bundle.
    pub fn new(
        root: impl Into<String>,
        documents: BTreeMap<String, Vec<u8>>,
        limits: &ProfileLimits,
    ) -> Result<Self> {
        limits.validate()?;
        check_size(
            "bundle sources",
            documents.len(),
            limits.maximum_source_files,
        )?;
        let mut sources = BundleSources::default();
        for (id, bytes) in documents {
            if id.is_empty()
                || id.len() > limits.maximum_identifier_bytes
                || id.contains(['\\', ':'])
                || id.chars().any(char::is_control)
                || id.split('/').any(|part| matches!(part, "" | "." | ".."))
            {
                return Err(invalid_path());
            }
            if bytes.len() > limits.maximum_source_bytes - sources.total_bytes {
                return Err(ProfileError::CapacityExceeded {
                    resource: "bundle bytes",
                    maximum: limits.maximum_source_bytes,
                });
            }
            check_size("document bytes", bytes.len(), limits.maximum_document_bytes)?;
            sources.total_bytes += bytes.len();
            sources.longest_document = sources.longest_document.max(bytes.len());
            sources.longest_id = sources.longest_id.max(id.len());
            let text =
                rsi_counters::observe!(Encoding, String::from_utf8(bytes)).map_err(|_| {
                    ProfileError::Source {
                        message: "bundle source is not UTF-8".into(),
                    }
                })?;
            sources.documents.insert(id, text.into_boxed_str());
        }
        let root = root.into();
        if !sources.documents.contains_key(&root) {
            return Err(missing_root());
        }
        Ok(Self {
            root,
            sources: Arc::new(sources),
        })
    }

    /// Exact root document identity inside the bundle.
    pub fn root(&self) -> &str {
        &self.root
    }

    /// Original UTF-8 source of the selected member.
    pub fn root_document(&self) -> &str {
        &self.sources.documents[&self.root]
    }

    /// Selects a member as the root while sharing all immutable source bytes.
    pub fn with_root(&self, root: String) -> Result<Self> {
        if !self.sources.documents.contains_key(&root) {
            return Err(missing_root());
        }
        Ok(Self {
            root,
            sources: self.sources.clone(),
        })
    }

    pub(super) fn check_limits(&self, limits: &ProfileLimits) -> Result<()> {
        if self.sources.longest_id > limits.maximum_identifier_bytes {
            return Err(invalid_path());
        }
        check_size(
            "bundle sources",
            self.sources.documents.len(),
            limits.maximum_source_files,
        )?;
        check_size(
            "bundle bytes",
            self.sources.total_bytes,
            limits.maximum_source_bytes,
        )?;
        check_size(
            "document bytes",
            self.sources.longest_document,
            limits.maximum_document_bytes,
        )
    }

    pub(super) fn read(&self, requested: &Path) -> Result<&str> {
        let id = requested.to_str().ok_or_else(invalid_path)?;
        self.sources
            .documents
            .get(id)
            .map(AsRef::as_ref)
            .ok_or_else(|| ProfileError::Source {
                message: "required bundle document is absent".into(),
            })
    }
}

fn missing_root() -> ProfileError {
    ProfileError::Source {
        message: "bundle root is absent".into(),
    }
}

fn invalid_path() -> ProfileError {
    ProfileError::Source {
        message: "bundle source identity must remain within its relative root".into(),
    }
}

fn check_size(resource: &'static str, size: usize, maximum: usize) -> Result<()> {
    if size > maximum {
        return Err(ProfileError::CapacityExceeded { resource, maximum });
    }
    Ok(())
}

pub(super) fn resolve_include(base: &Path, requested: &str) -> Result<PathBuf> {
    if requested.is_empty()
        || requested.starts_with('/')
        || requested.contains(['\\', ':'])
        || requested.chars().any(char::is_control)
    {
        return Err(invalid_path());
    }
    let base = base.to_str().ok_or_else(invalid_path)?;
    let mut parts = base
        .split('/')
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>();
    for part in requested.split('/') {
        match part {
            "" => return Err(invalid_path()),
            "." => {}
            ".." => {
                parts.pop().ok_or_else(invalid_path)?;
            }
            part => parts.push(part),
        }
    }
    if parts.is_empty() {
        return Err(invalid_path());
    }
    Ok(PathBuf::from(parts.join("/")))
}
