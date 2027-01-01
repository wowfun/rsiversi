use super::{CatalogInner, LoadGate, NativeCatalog, NativeExecutor, StagedArtifact};
use crate::{LoaderError, NativeFactory, NativeModule};
use rsi_meta::ResolvedFactory;
use std::path::Path;
use std::sync::atomic::Ordering;
use std::sync::mpsc::RecvTimeoutError;
use std::sync::{Arc, Weak};

const MAXIMUM_SOURCE_REKEYS: usize = 8;

#[derive(Debug)]
struct SourceRekeyBudget {
    remaining: usize,
}

impl SourceRekeyBudget {
    const fn new() -> Self {
        Self {
            remaining: MAXIMUM_SOURCE_REKEYS,
        }
    }

    fn consume(&mut self) -> Result<(), LoaderError> {
        if self.remaining == 0 {
            return Err(LoaderError::InvalidInput(format!(
                "native artifact changed more than {MAXIMUM_SOURCE_REKEYS} times while loading"
            )));
        }
        self.remaining -= 1;
        Ok(())
    }
}

// Rust drops fields in declaration order. Retire the file and its staging
// charge before the last catalog owner can unlock the cache directory.
pub(crate) struct StagedModuleLoad {
    pub(crate) artifact: StagedArtifact,
    pub(crate) catalog: Arc<CatalogInner>,
}

impl NativeCatalog {
    pub(super) fn load_inner(
        &self,
        source: &Path,
        expected: Option<&str>,
    ) -> Result<ResolvedFactory, LoaderError> {
        let _admission = self.try_reserve_load()?;
        let mut digest = Self::source_digest(source)?;
        let mut staged = None;
        let mut rekeys = SourceRekeyBudget::new();
        loop {
            check_expected_digest(&digest, expected)?;
            if let Some(module) = self.live_module(&digest) {
                return Ok(NativeFactory::resolved(module));
            }
            let load_gate = self.load_gate(&digest);
            let load = load_gate
                .callback
                .lock()
                .expect("native load gate poisoned");
            if load_gate.timed_out.load(Ordering::Acquire) {
                return Err(LoaderError::Callback {
                    operation: "load",
                    message: "a previous timed-out worker is still inside this artifact".to_owned(),
                });
            }
            let authoritative = if let Some(module) = self.live_module(&digest) {
                // A waiter must recheck the source after the winner finishes.
                // A private copy from a previous pass is already stable.
                if staged.is_some() || Self::source_digest(source)? == digest {
                    return Ok(NativeFactory::resolved(module));
                }
                let copy = self.stage_source(source)?;
                if copy.digest == digest {
                    return Ok(NativeFactory::resolved(module));
                }
                copy
            } else {
                let copy = match staged.take() {
                    Some(copy) => copy,
                    None => self.stage_source(source)?,
                };
                if copy.digest == digest {
                    return self
                        .load_staged(copy, digest, &load_gate)
                        .map(NativeFactory::resolved);
                }
                copy
            };
            drop(load);
            rekeys.consume()?;
            digest.clone_from(&authoritative.digest);
            staged = Some(authoritative);
        }
    }

    fn live_module(&self, digest: &str) -> Option<Arc<NativeModule>> {
        self.inner
            .modules
            .lock()
            .expect("catalog poisoned")
            .get(digest)
            .and_then(Weak::upgrade)
    }

    fn load_gate(&self, digest: &str) -> Arc<LoadGate> {
        let mut gates = self.inner.load_gates.lock().expect("catalog poisoned");
        if let Some(gate) = gates.get(digest).and_then(Weak::upgrade) {
            gate
        } else {
            gates.retain(|_, gate| gate.strong_count() != 0);
            let gate = Arc::new(LoadGate::default());
            gates.insert(digest.to_owned(), Arc::downgrade(&gate));
            gate
        }
    }

    fn load_staged(
        &self,
        staged: StagedArtifact,
        digest: String,
        load_gate: &Arc<LoadGate>,
    ) -> Result<Arc<NativeModule>, LoaderError> {
        let lane = self.inner.executor.get_or_try_init(|| {
            let limits = &self.inner.options.limits;
            NativeExecutor::new(
                limits.maximum_concurrent_callbacks,
                limits.maximum_concurrent_destructions,
                limits.maximum_cache_artifacts,
                limits.maximum_live_instances,
            )
        })?;
        let factory_destruction_permit = lane.reserve_factory_destruction()?;
        let timeout = self.inner.options.callback_timeout;
        let worker_gate = Arc::clone(load_gate);
        let executor = lane.clone();
        let catalog = Arc::clone(&self.inner);
        let receiver = lane.spawn_blocking_callback("load", move || {
            // SAFETY: The private staged file contains the exact bytes
            // hashed by this catalog and the caller trusts its code.
            let result = unsafe {
                NativeModule::load(
                    StagedModuleLoad {
                        artifact: staged,
                        catalog,
                    },
                    executor,
                    factory_destruction_permit,
                    timeout,
                )
            }
            .map(Arc::new);
            drop(worker_gate);
            result
        })?;
        let loaded = match receiver.recv_timeout(timeout) {
            Ok(result) => result?,
            Err(RecvTimeoutError::Timeout) => {
                load_gate.timed_out.store(true, Ordering::Release);
                return Err(LoaderError::Timeout("native module initialization"));
            }
            Err(RecvTimeoutError::Disconnected) => {
                return Err(LoaderError::Callback {
                    operation: "load",
                    message: "native load worker disconnected".to_owned(),
                });
            }
        };
        self.commit_cache(&digest, loaded.staged_artifact())?;
        // Only the owner of this digest gate can publish its module.
        let mut modules = self.inner.modules.lock().expect("catalog poisoned");
        modules.retain(|_, module| module.strong_count() != 0);
        modules.insert(digest, Arc::downgrade(&loaded));
        Ok(loaded)
    }
}

fn check_expected_digest(digest: &str, expected: Option<&str>) -> Result<(), LoaderError> {
    if expected.is_some_and(|expected| digest != expected) {
        Err(LoaderError::ArtifactDigestMismatch)
    } else {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::{MAXIMUM_SOURCE_REKEYS, SourceRekeyBudget};

    #[test]
    fn source_rekey_budget_accepts_exactly_its_documented_limit() {
        let mut budget = SourceRekeyBudget::new();
        for _ in 0..MAXIMUM_SOURCE_REKEYS {
            budget.consume().expect("rekey inside budget");
        }
        let error = budget.consume().expect_err("one rekey beyond the budget");
        assert!(error.to_string().contains("changed more than 8 times"));
    }
}
