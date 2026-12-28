use super::{ProfileCandidate, ProfileError, ProfileLimits, Result, WatcherHealth};
use crate::native_source::{SourceStamp, read_profile_source_with_stamp};
use sha2::{Digest as _, Sha256};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct WatchPlan(Arc<WatchPlanInner>);

#[derive(Debug, Eq, PartialEq)]
struct WatchPlanInner {
    fingerprints: BTreeMap<PathBuf, [u8; 32]>,
    stamps: BTreeMap<PathBuf, SourceStamp>,
}

impl WatchPlan {
    pub(super) fn fingerprints(&self) -> &BTreeMap<PathBuf, [u8; 32]> {
        &self.0.fingerprints
    }

    fn capture<'a>(
        paths: impl IntoIterator<Item = &'a PathBuf>,
        limits: &ProfileLimits,
    ) -> Result<Self> {
        let mut fingerprints = BTreeMap::new();
        let mut stamps = BTreeMap::new();
        let mut total = 0_usize;
        for path in paths {
            let (_, bytes, stamp) =
                read_profile_source_with_stamp(path, limits.maximum_document_bytes).map_err(
                    |error| {
                        if error.kind() == std::io::ErrorKind::InvalidData {
                            ProfileError::CapacityExceeded {
                                resource: "document bytes",
                                maximum: limits.maximum_document_bytes,
                            }
                        } else {
                            ProfileError::Source {
                                message: "cannot read a required watched source".to_owned(),
                            }
                        }
                    },
                )?;
            total = total
                .checked_add(bytes.len())
                .ok_or(ProfileError::CapacityExceeded {
                    resource: "source bytes",
                    maximum: limits.maximum_source_bytes,
                })?;
            if total > limits.maximum_source_bytes {
                return Err(ProfileError::CapacityExceeded {
                    resource: "source bytes",
                    maximum: limits.maximum_source_bytes,
                });
            }
            rsi_counters::observe!(Fingerprinting);
            let digest: [u8; 32] = rsi_counters::observe!(Hashing, Sha256::digest(&bytes)).into();
            fingerprints.insert(path.clone(), digest);
            stamps.insert(path.clone(), stamp);
        }
        Ok(Self(Arc::new(WatchPlanInner {
            fingerprints,
            stamps,
        })))
    }

    pub(super) fn recapture(&self, limits: &ProfileLimits) -> Result<Self> {
        Self::capture(self.0.fingerprints.keys(), limits)
    }

    pub(super) fn metadata_unchanged(&self) -> bool {
        self.0.stamps.iter().all(|(path, expected)| {
            path.symlink_metadata().is_ok_and(|metadata| {
                metadata.is_file() && SourceStamp::from_metadata(&metadata) == *expected
            })
        })
    }

    pub(super) fn health(&self) -> WatcherHealth {
        if self.0.fingerprints.is_empty() {
            WatcherHealth::Inactive
        } else {
            WatcherHealth::Healthy
        }
    }

    pub(super) fn take(candidate: &mut ProfileCandidate) -> Self {
        // Activation always compiles real inputs. Preview-only file overrides
        // never enter a controller, so every watched file already has a stamp.
        let fingerprints = if candidate.watch_paths().is_empty() {
            BTreeMap::new()
        } else {
            std::mem::take(&mut candidate.source_fingerprints)
        };
        Self(Arc::new(WatchPlanInner {
            fingerprints,
            stamps: std::mem::take(&mut candidate.source_stamps),
        }))
    }
}

#[cfg(test)]
mod watch_tests {
    use super::*;
    use crate::{ProfileCompiler, ProfileEnvironment, ProfileProgram};
    use std::fs;

    #[cfg(unix)]
    #[test]
    fn atomic_save_with_unchanged_length_and_mtime_wakes_the_content_check() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("profile.toml");
        fs::write(&path, b"format = 1\n# one\n").unwrap();
        let limits = ProfileLimits::default();
        let plan = WatchPlan::capture([&path], &limits).unwrap();
        let changed = temp.path().join("changed");
        fs::write(&changed, b"format = 1\n# two\n").unwrap();
        fs::File::open(&changed)
            .unwrap()
            .set_modified(path.metadata().unwrap().modified().unwrap())
            .unwrap();
        fs::rename(changed, path).unwrap();
        assert!(!plan.metadata_unchanged());
    }

    #[test]
    fn metadata_fast_path_coherent_compile_baseline_and_forced_audit_work() {
        let temporary = tempfile::tempdir().unwrap();
        let path = temporary.path().join("profile.toml");
        fs::write(&path, b"format = 1\n").unwrap();
        let limits = ProfileLimits::default();
        let baseline = WatchPlan::capture(std::slice::from_ref(&path), &limits).unwrap();

        assert!(baseline.metadata_unchanged());
        fs::write(&path, b"format = 2\n").unwrap();
        let changed = baseline.recapture(&limits).unwrap();
        assert_ne!(changed.fingerprints(), baseline.fingerprints());

        // A save between compilation and installation must be visible on the first probe.
        fs::write(&path, b"format = 1\n# v1\n").unwrap();
        let compiler = ProfileCompiler::new(
            ProfileEnvironment::without_paths("linux", BTreeMap::new()).unwrap(),
            limits.clone(),
        );
        let mut candidate = compiler.compile(&ProfileProgram::from_file(&path)).unwrap();
        fs::write(&path, b"format = 1\n# v2-saved-before-establish\n").unwrap();
        let established = WatchPlan::take(&mut candidate);
        assert!(!established.metadata_unchanged());
        let detected = established.recapture(&limits).unwrap();
        assert_ne!(detected.fingerprints(), established.fingerprints());
    }
}
