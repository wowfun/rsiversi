use super::{
    Dependencies, MAX_LOCK_DOCUMENT_BYTES, MAX_OBJECTS, MAX_PACKAGES, PackageLease, PackageStore,
    validate_acyclic,
};
use crate::{Error, Result, invalid};
use crate::{InstallSource, Interface};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

pub(super) const DOCUMENT: &str = "profile-roots.json";
type Roots = BTreeMap<String, String>;

/// Newly admitted packages and temporary leases that keep their closures alive.
#[derive(Debug)]
pub struct StagedPackages {
    /// Package names produced by the importer and their exact manifest digests.
    pub packages: BTreeMap<String, String>,
    /// Produced root digests and their process leases; dropping these releases staging.
    pub leases: BTreeMap<String, Arc<PackageLease>>,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Document {
    format: u32,
    profiles: BTreeMap<String, Roots>,
}

fn validate(roots: &Roots) -> Result<()> {
    if roots.len() > MAX_PACKAGES {
        return Err(invalid("profile root capacity"));
    }
    for (digest, name) in roots {
        crate::hash(digest)?;
        crate::identifier(name)?;
    }
    Ok(())
}
fn profile_key(key: &str) -> Result<()> {
    if let Some((owner, name)) = key.split_once('/') {
        crate::identifier(owner)?;
        crate::identifier(name)
    } else {
        crate::identifier(key)
    }
}

impl PackageStore {
    fn read_profiles(&self) -> Result<Document> {
        let bytes = match self.root.read(DOCUMENT, MAX_LOCK_DOCUMENT_BYTES) {
            Ok(bytes) => bytes,
            Err(Error::Io(e)) if e.kind() == std::io::ErrorKind::NotFound => {
                return Ok(Document {
                    format: 1,
                    profiles: BTreeMap::new(),
                });
            }
            Err(e) => return Err(e),
        };
        let document: Document =
            serde_json::from_slice(&bytes).map_err(|e| invalid(e.to_string()))?;
        if document.format != 1 || document.profiles.len() > MAX_PACKAGES {
            return Err(invalid("profile root document bounds or format"));
        }
        for (name, roots) in &document.profiles {
            profile_key(name)?;
            validate(roots)?;
        }
        Ok(document)
    }

    /// Reads one profile's exact retained digests and their package names.
    pub fn profile_roots(&self, profile: &str) -> Result<BTreeMap<String, String>> {
        profile_key(profile)?;
        let _writer = self.root.lock("writer.lock", true)?;
        Ok(self
            .read_profiles()?
            .profiles
            .remove(profile)
            .unwrap_or_default())
    }

    /// Publishes a replacement only if the current roots still match the caller's snapshot.
    pub fn replace_profile_roots(
        &self,
        profile: &str,
        expected: &BTreeMap<String, String>,
        next: &BTreeMap<String, String>,
    ) -> Result<()> {
        profile_key(profile)?;
        validate(expected)?;
        validate(next)?;
        let unchanged = expected == next;
        let _coordinator = self.root.lock("writer.lock", unchanged)?;
        let mut document = self.read_profiles()?;
        let current = document.profiles.remove(profile).unwrap_or_default();
        if &current != expected {
            return Err(invalid("profile roots changed"));
        }
        if unchanged {
            return Ok(());
        }
        let selected = self.resolution_unlocked()?;
        {
            let active = self
                .processes
                .lock()
                .map_err(|_| invalid("process lease lock poisoned"))?;
            for (digest, name) in next {
                if current.get(digest) == Some(name) {
                    continue;
                }
                let globally_selected = selected
                    .packages
                    .get(name)
                    .is_some_and(|row| &row.digest == digest);
                let held = active
                    .get(digest)
                    .and_then(std::sync::Weak::upgrade)
                    .is_some_and(|lease| &lease.manifest().name == name);
                let retained = document
                    .profiles
                    .values()
                    .any(|roots| roots.get(digest) == Some(name));
                if !globally_selected && !held && !retained {
                    return Err(invalid("profile root is not selected or leased"));
                }
            }
        }
        if !next.is_empty() {
            self.walk_profile_roots(
                next.iter()
                    .filter(|(digest, name)| current.get(*digest) != Some(*name))
                    .map(|(digest, name)| (digest.clone(), name.clone()))
                    .collect(),
            )?;
            document.profiles.insert(profile.to_owned(), next.clone());
        } else if document.profiles.is_empty() {
            return self.root.remove_file(DOCUMENT);
        }
        if document.profiles.len() > MAX_PACKAGES {
            return Err(invalid("profile capacity"));
        }
        let bytes = serde_json::to_vec(&document).map_err(|e| invalid(e.to_string()))?;
        if bytes.len() > MAX_LOCK_DOCUMENT_BYTES {
            return Err(invalid("profile root document capacity"));
        }
        self.root.write(DOCUMENT, &bytes, true)
    }

    /// Admits importer output and pins its roots without changing any selection.
    /// Profile roots supply already admitted dependencies, not publication authority.
    pub fn stage_for_process(
        &self,
        profile: &str,
        sources: &[InstallSource],
        interfaces: &[Interface],
        target: &str,
        check: impl FnOnce() -> Result<()>,
    ) -> Result<StagedPackages> {
        profile_key(profile)?;
        if sources.is_empty() || sources.len() > MAX_PACKAGES {
            return Err(invalid("installation source count"));
        }
        let _writer = self.root.lock("writer.lock", false)?;
        let global = self.resolution_unlocked()?;
        let candidates = Self::admit_sources(sources, &[], interfaces, target, &global)?;
        let mut previous = None;
        let mut dependencies = Dependencies::new();
        let mut packages = BTreeMap::new();
        let mut referenced = BTreeSet::new();
        for (name, (digest, manifest, _)) in &candidates {
            packages.insert(name.clone(), digest.clone());
            for edge in &manifest.dependencies {
                if candidates
                    .get(&edge.name)
                    .is_some_and(|(digest, _, _)| digest == &edge.digest)
                {
                    referenced.insert(edge.digest.as_str());
                    dependencies.entry(name).or_default().push(&edge.name);
                    continue;
                }
                if global
                    .packages
                    .get(&edge.name)
                    .is_some_and(|selected| selected.digest == edge.digest)
                {
                    continue;
                }
                let admitted = match &previous {
                    Some(objects) => objects,
                    None => previous.insert(self.previous_objects(profile)?),
                };
                if !admitted.contains(&edge.digest)
                    || self.read_object(&edge.digest)?.1.name != edge.name
                {
                    return Err(invalid("profile dependency is not admitted"));
                }
            }
        }
        validate_acyclic(dependencies)?;
        self.publish_objects(&candidates, None, check, || {
            let leases = packages
                .iter()
                .filter(|(_, digest)| !referenced.contains(digest.as_str()))
                .map(|(name, digest)| {
                    self.acquire_process_unlocked(name, digest)
                        .map(|lease| (digest.clone(), lease))
                })
                .collect::<Result<_>>()?;
            Ok(StagedPackages { packages, leases })
        })
    }

    fn previous_objects(&self, profile: &str) -> Result<BTreeSet<String>> {
        let previous_roots = self
            .read_profiles()?
            .profiles
            .remove(profile)
            .unwrap_or_default();
        let mut previous = self.walk_profile_roots(previous_roots.into_iter().collect())?;
        for lease in self
            .processes
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .values()
            .filter_map(std::sync::Weak::upgrade)
        {
            previous.extend(
                lease
                    .directories
                    .iter()
                    .filter_map(|dir| dir.path.file_name()?.to_str().map(str::to_owned)),
            );
        }
        Ok(previous)
    }

    pub(super) fn profile_objects(&self) -> Result<BTreeSet<String>> {
        let pending = self
            .read_profiles()?
            .profiles
            .into_values()
            .flatten()
            .collect();
        self.walk_profile_roots(pending)
    }
    fn walk_profile_roots(&self, mut pending: Vec<(String, String)>) -> Result<BTreeSet<String>> {
        let mut seen = BTreeMap::new();
        while let Some((digest, name)) = pending.pop() {
            if let Some(previous) = seen.get(&digest) {
                if previous != &name {
                    return Err(invalid("profile object has two names"));
                }
                continue;
            }
            if seen.len() >= MAX_OBJECTS {
                return Err(invalid("profile closure capacity"));
            }
            let (_, manifest) = self.read_object(&digest)?;
            if manifest.name != name {
                return Err(invalid("profile object identity differs"));
            }
            seen.insert(digest, name);
            pending.extend(
                manifest
                    .dependencies
                    .into_iter()
                    .map(|dependency| (dependency.digest, dependency.name)),
            );
        }
        Ok(seen.into_keys().collect())
    }
}
