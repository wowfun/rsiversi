//! Frozen five-root filesystem authority shared by composition hosts and offline maintenance.

#![deny(unsafe_code)]
#![warn(missing_docs)]
#![allow(clippy::missing_errors_doc)]

use std::path::{Path, PathBuf};

/// Failure validating one required Host root path.
#[derive(Clone, Debug, Eq, PartialEq, thiserror::Error)]
#[error("{kind} path `{path}` is not absolute")]
pub struct HostPathError {
    /// Logical path role.
    pub kind: &'static str,
    /// Rejected path.
    pub path: PathBuf,
}

/// Frozen filesystem authority supplied to one Host.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct HostPaths {
    config: PathBuf,
    data: PathBuf,
    state: PathBuf,
    cache: PathBuf,
    tmp: PathBuf,
}

impl HostPaths {
    /// Validates five explicit absolute path authorities without accessing them.
    pub fn new(
        config: impl Into<PathBuf>,
        data: impl Into<PathBuf>,
        state: impl Into<PathBuf>,
        cache: impl Into<PathBuf>,
        tmp: impl Into<PathBuf>,
    ) -> Result<Self, HostPathError> {
        let config = absolute("config", config.into())?;
        let data = absolute("data", data.into())?;
        let state = absolute("state", state.into())?;
        let cache = absolute("cache", cache.into())?;
        let tmp = absolute("tmp", tmp.into())?;
        Ok(Self {
            config,
            data,
            state,
            cache,
            tmp,
        })
    }

    /// Configuration root selected by the application.
    pub fn config(&self) -> &Path {
        &self.config
    }

    /// Durable user data root selected by the application.
    pub fn data(&self) -> &Path {
        &self.data
    }

    /// Parent for private per-operation scratch directories.
    pub fn tmp(&self) -> &Path {
        &self.tmp
    }

    /// Durable state root selected by the application.
    pub fn state(&self) -> &Path {
        &self.state
    }

    /// Rebuildable cache root selected by the application.
    pub fn cache(&self) -> &Path {
        &self.cache
    }
}

fn absolute(kind: &'static str, path: PathBuf) -> Result<PathBuf, HostPathError> {
    if path.is_absolute() {
        Ok(path)
    } else {
        Err(HostPathError { kind, path })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_relative_roots_without_filesystem_io() {
        assert_eq!(
            HostPaths::new("relative", "/data", "/state", "/cache", "/tmp").unwrap_err(),
            HostPathError {
                kind: "config",
                path: PathBuf::from("relative"),
            }
        );
    }
}
