use super::{ProfileCandidate, ProfileError, ProfileLimits, Result, WatcherHealth};
use crate::native_source::{SourceStamp, read_profile_source_with_stamp};
use sha2::{Digest as _, Sha256};
use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;
use std::sync::Arc;

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct WatchPlan(Arc<WatchPlanInner>);

#[derive(Debug, Eq, PartialEq)]
struct WatchPlanInner {
    fingerprints: BTreeMap<PathBuf, [u8; 32]>,
    stamps: BTreeMap<PathBuf, SourceStamp>,
}

pub(super) enum WatchProbe {
    MetadataUnchanged,
    ContentVerified(WatchPlan),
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

    pub(super) fn probe(
        baseline: &Self,
        limits: &ProfileLimits,
        force_content_audit: bool,
    ) -> Result<WatchProbe> {
        if !force_content_audit && baseline.metadata_unchanged(limits) {
            return Ok(WatchProbe::MetadataUnchanged);
        }
        Self::capture(baseline.0.fingerprints.keys(), limits).map(WatchProbe::ContentVerified)
    }

    pub(super) fn metadata_unchanged(&self, limits: &ProfileLimits) -> bool {
        for (path, expected) in &self.0.stamps {
            let Ok(actual) = source_stamp(path, limits) else {
                return false;
            };
            if &actual != expected {
                return false;
            }
        }
        true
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

fn source_stamp(path: &PathBuf, limits: &ProfileLimits) -> Result<SourceStamp> {
    let metadata = fs::symlink_metadata(path).map_err(|_| ProfileError::Source {
        message: "cannot read a required watched source".to_owned(),
    })?;
    if !metadata.file_type().is_file() {
        return Err(ProfileError::Source {
            message: "a required watched source is not a regular file".to_owned(),
        });
    }
    let length = metadata.len();
    if length > limits.maximum_document_bytes as u64 {
        return Err(ProfileError::CapacityExceeded {
            resource: "document bytes",
            maximum: limits.maximum_document_bytes,
        });
    }
    Ok(SourceStamp {
        length,
        modified: metadata.modified().ok(),
    })
}

#[cfg(test)]
mod watch_tests {
    use super::*;
    use crate::{ProfileCompiler, ProfileEnvironment, ProfileProgram};

    #[test]
    fn metadata_fast_path_coherent_compile_baseline_and_forced_audit_work() {
        let temporary = tempfile::tempdir().unwrap();
        let path = temporary.path().join("profile.toml");
        fs::write(&path, b"format = 1\n").unwrap();
        let limits = ProfileLimits::default();
        let baseline = WatchPlan::capture(std::slice::from_ref(&path), &limits).unwrap();

        assert!(matches!(
            WatchPlan::probe(&baseline, &limits, false).unwrap(),
            WatchProbe::MetadataUnchanged
        ));
        fs::write(&path, b"format = 2\n").unwrap();
        let WatchProbe::ContentVerified(changed) =
            WatchPlan::probe(&baseline, &limits, true).unwrap()
        else {
            panic!("forced audit must hash content");
        };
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
        let WatchProbe::ContentVerified(detected) =
            WatchPlan::probe(&established, &limits, false).unwrap()
        else {
            panic!("post-compile save was masked");
        };
        assert_ne!(detected.fingerprints(), established.fingerprints());
    }
}
