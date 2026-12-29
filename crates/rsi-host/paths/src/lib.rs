//! Frozen five-root filesystem authority shared by composition hosts and offline maintenance.

#![deny(unsafe_code)]
#![warn(missing_docs)]
#![allow(clippy::missing_errors_doc)]

use std::path::{Path, PathBuf};
use std::sync::Arc;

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
pub struct HostPaths(Arc<Roots>);

#[derive(Debug, Eq, PartialEq)]
struct Roots {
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
        Ok(Self(Arc::new(Roots {
            config: absolute("config", config.into())?,
            data: absolute("data", data.into())?,
            state: absolute("state", state.into())?,
            cache: absolute("cache", cache.into())?,
            tmp: absolute("tmp", tmp.into())?,
        })))
    }

    /// Configuration root selected by the application.
    pub fn config(&self) -> &Path {
        &self.0.config
    }

    /// Durable user data root selected by the application.
    pub fn data(&self) -> &Path {
        &self.0.data
    }

    /// Parent for private per-operation scratch directories.
    pub fn tmp(&self) -> &Path {
        &self.0.tmp
    }

    /// Durable state root selected by the application.
    pub fn state(&self) -> &Path {
        &self.0.state
    }

    /// Rebuildable cache root selected by the application.
    pub fn cache(&self) -> &Path {
        &self.0.cache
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
    fn clones_share_the_exact_root_spellings() {
        let root = Path::new(if cfg!(windows) {
            r"C:\host\.\operator"
        } else {
            "/host/./operator"
        });
        let names = ["config", "data", "state", "cache", "tmp"];
        let [config, data, state, cache, tmp] = names.map(|name| root.join(name));
        let paths = HostPaths::new(config, data, state, cache, tmp).unwrap();
        let copy = paths.clone();
        let getters = [
            HostPaths::config,
            HostPaths::data,
            HostPaths::state,
            HostPaths::cache,
            HostPaths::tmp,
        ];
        for (get, name) in getters.into_iter().zip(names) {
            assert_eq!(get(&copy).as_os_str(), root.join(name).as_os_str());
            assert!(std::ptr::eq(get(&paths), get(&copy)));
        }
    }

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
