use super::super::{CleanupReport, EffectHandle, EffectRecord, OwnedEffect, Runtime, RuntimeInner};
use super::RegistrationRemoval;
use std::fmt;
use std::sync::{Arc, Weak};

#[derive(Clone)]
pub(crate) struct RegistrationOwnership {
    pub(in crate::runtime) removal: Arc<RegistrationRemoval>,
    pub(super) effect: RegistrationEffect,
}

#[derive(Clone)]
pub(in crate::runtime) enum RegistrationEffect {
    Setup(OwnedEffect),
    Dynamic(EffectHandle),
    RegistryDynamic(RegistryEffectHandle),
}

#[derive(Clone)]
pub(in crate::runtime) struct RegistryEffectHandle {
    runtime: Weak<RuntimeInner>,
    record: Arc<EffectRecord>,
}

impl RegistryEffectHandle {
    pub(super) fn upgrade(&self) -> Option<EffectHandle> {
        Some(EffectHandle {
            runtime: Runtime {
                inner: self.runtime.upgrade()?,
            },
            record: Arc::clone(&self.record),
        })
    }
}

impl RegistrationEffect {
    pub(in crate::runtime) fn registry_dynamic(
        runtime: &Runtime,
        record: Arc<EffectRecord>,
    ) -> Self {
        Self::RegistryDynamic(RegistryEffectHandle {
            runtime: Arc::downgrade(&runtime.inner),
            record,
        })
    }
}

impl RegistrationOwnership {
    pub(in crate::runtime) fn new(
        removal: Arc<RegistrationRemoval>,
        effect: RegistrationEffect,
    ) -> Self {
        Self { removal, effect }
    }

    /// Only the registration that started removal may invoke a once listener.
    /// Cleanup continues under the effect owner without a separate waiter.
    pub(crate) fn retire(&self) -> bool {
        if !self.removal.start() {
            return false;
        }
        match &self.effect {
            RegistrationEffect::Setup(effect) => {
                let Some(_retention) = effect.detach() else {
                    return false;
                };
                self.removal.claim_detached_report();
                true
            }
            RegistrationEffect::Dynamic(effect) => effect.start_disposal(),
            RegistrationEffect::RegistryDynamic(effect) => effect
                .upgrade()
                .is_some_and(|effect| effect.start_disposal()),
        }
    }

    pub(in crate::runtime) fn registry_clone(&self) -> Self {
        let effect = match &self.effect {
            RegistrationEffect::Setup(effect) => RegistrationEffect::Setup(effect.clone()),
            RegistrationEffect::Dynamic(effect) => {
                RegistrationEffect::registry_dynamic(&effect.runtime, Arc::clone(&effect.record))
            }
            RegistrationEffect::RegistryDynamic(effect) => {
                RegistrationEffect::RegistryDynamic(effect.clone())
            }
        };
        Self {
            removal: Arc::clone(&self.removal),
            effect,
        }
    }

    pub(crate) async fn dispose(&self) -> (CleanupReport, bool) {
        match &self.effect {
            RegistrationEffect::Setup(effect) => {
                let retention = effect.detach();
                if retention.is_some() {
                    self.removal.claim_detached_report();
                }
                self.removal.start();
                let result = self.removal.join().await;
                drop(retention);
                (self.removal.report(&result), result.unwrap_or(false))
            }
            RegistrationEffect::Dynamic(effect) => {
                let report = effect.dispose().await;
                let removed = self.removal.join().await.unwrap_or(false);
                (report, removed)
            }
            RegistrationEffect::RegistryDynamic(effect) => {
                let report = if let Some(effect) = effect.upgrade() {
                    effect.dispose().await
                } else {
                    self.removal.start();
                    let result = self.removal.join().await;
                    self.removal.report(&result)
                };
                let removed = self.removal.join().await.unwrap_or(false);
                (report, removed)
            }
        }
    }
}

impl fmt::Debug for RegistrationOwnership {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("RegistrationOwnership")
            .field("owner", &self.removal.owner())
            .finish_non_exhaustive()
    }
}
