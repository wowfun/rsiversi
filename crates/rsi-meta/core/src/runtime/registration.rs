use super::ownership::{RegistrationEffect, RegistrationRemoval, RemovalAction};
use super::{
    ChildPosition, CleanupReport, Context, GenerationEffects, MetaError, Owner,
    RegistrationOwnership, Result, Runtime, RuntimeIdentity,
};
use crate::RegistrationId;
use std::borrow::Cow;
use std::fmt;
use std::sync::atomic::Ordering;
use std::sync::{Arc, Weak};

/// Narrow authority for a Local registrar to own one exact generation's effects.
/// It has no service, child-application, or Portable invocation authority.
#[derive(Clone, Debug)]
pub struct RegistrationContext {
    identity: RuntimeIdentity,
    owner: Owner,
    generation: Weak<GenerationEffects>,
    owns_setup: bool,
}

/// Immutable registration identity and position; it grants no mutation authority.
#[derive(Clone)]
pub struct RegistrationPosition {
    pub(super) position: ChildPosition,
    id: RegistrationId,
    removal: Arc<RegistrationRemoval>,
}
impl fmt::Debug for RegistrationPosition {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RegistrationPosition")
            .field("position", &self.position)
            .field("id", &self.id)
            .field("admitting", &self.is_admitting())
            .finish_non_exhaustive()
    }
}
impl RegistrationPosition {
    /// The Runtime-local identity supplied to this registration's undo.
    pub fn id(&self) -> RegistrationId {
        self.id
    }

    /// Whether the exact contribution still admits newly captured work.
    /// A registrar checks this when capturing a dispatch or admitting an action.
    pub fn is_admitting(&self) -> bool {
        self.removal.is_admitting()
    }
}

/// Exact effect-owned contribution lease. Drop closes admission and removes the
/// contribution; explicit disposal also joins its effect accounting and report.
#[derive(Debug)]
pub struct RegistrationLease {
    ownership: RegistrationOwnership,
}
impl RegistrationLease {
    /// Closes admission and starts exact withdrawal without waiting for cleanup.
    /// Repeated calls are harmless. [Disposal](Self::dispose) joins the same result.
    pub fn retire(&self) {
        self.ownership.retire();
    }

    /// Closes this contribution and joins the same cleanup as generation retirement.
    pub async fn dispose(&self) -> CleanupReport {
        self.ownership.dispose().await
    }
}
impl Drop for RegistrationLease {
    fn drop(&mut self) {
        self.retire();
    }
}

impl Context {
    /// Issues a narrow Local registration credential for this exact generation.
    /// Root and stale owners are rejected.
    pub fn registration_context(&self) -> Result<RegistrationContext> {
        self.runtime.ensure_admitting()?;
        let owner = self.owner.ok_or_else(|| {
            MetaError::InvalidInput("the root context cannot own a registration".into())
        })?;
        let generation = if let Some(setup) = &self.setup_effect {
            setup
                .live_generation()
                .ok_or_else(|| owner.stale())?
                .clone()
        } else {
            let fiber = self.runtime.owner_fiber(owner)?;
            let data = owner.live_on(&fiber)?;
            let active = data.active.as_ref().expect("live Fiber has a generation");
            Arc::downgrade(&active.effect_owner)
        };
        Ok(RegistrationContext {
            identity: self.runtime_identity(),
            owner,
            generation,
            owns_setup: self.setup_effect.is_some(),
        })
    }
}

impl RegistrationContext {
    /// Identifies the Runtime whose exact generation owns this registration.
    pub fn runtime_identity(&self) -> &RuntimeIdentity {
        &self.identity
    }

    /// Installs exact undo before publishing one Local contribution.
    ///
    /// The synchronous publication closure only performs the bounded registrar
    /// insertion. It must not call plugin code, reenter Meta, or wait. The undo
    /// closure receives the exact [registration ID](RegistrationPosition::id),
    /// including on failed publication. It removes only that insertion.
    /// Business callbacks execute outside this publication operation.
    /// Loading joins setup rollback; Active installs a dynamic effect.
    pub fn register<T>(
        &self,
        label: impl Into<Cow<'static, str>>,
        undo: impl FnOnce(RegistrationId) -> std::result::Result<(), String> + Send + 'static,
        publish: impl FnOnce(RegistrationPosition) -> Result<T>,
    ) -> Result<(T, RegistrationLease)> {
        let owner = self.owner;
        rsi_counters::observe!(Verification);
        let generation = self.generation.upgrade().ok_or_else(|| owner.stale())?;
        let fiber = generation.fiber.upgrade().ok_or_else(|| owner.stale())?;
        let runtime = Runtime {
            inner: fiber.runtime.upgrade().ok_or_else(|| owner.stale())?,
        };
        let _admission = runtime.begin_admission()?;
        let sequence = runtime
            .inner
            .next_registration
            .fetch_update(Ordering::AcqRel, Ordering::Acquire, |value| {
                value.checked_add(1)
            })
            .map_err(|_| MetaError::CapacityExhausted {
                resource: "registration identities",
            })?
            + 1;
        let id = RegistrationId(sequence);
        let label = label.into();
        runtime.validate_effect_label(&label)?;
        let removal = RegistrationRemoval::new(
            &runtime,
            owner,
            RemovalAction::Local(rsi_counters::Mutex::new(Some(Box::new(move || undo(id))))),
            label,
        );
        let cleanup = super::effects::EffectCleanup::Registration(Arc::clone(&removal));
        let (position, effect) = {
            let mut data = owner.live_on(&fiber)?;
            let position = data
                .position
                .as_ref()
                .expect("live Fiber occupies a position")
                .position();
            let active = data.active.as_mut().expect("live Fiber has a generation");
            let effect = if active.published {
                let effect = runtime.install_single_effect(
                    owner,
                    active,
                    removal.cleanup_label.clone(),
                    cleanup,
                )?;
                RegistrationEffect::registry_dynamic(&runtime, effect.record)
            } else {
                let setup = active
                    .setup_effect
                    .as_ref()
                    .filter(|record| self.owns_setup && record.is_open())
                    .ok_or_else(|| owner.stale())?;
                RegistrationEffect::Setup(setup.defer_owned(&runtime, cleanup)?)
            };
            (position, effect)
        };
        let lease = RegistrationLease {
            ownership: RegistrationOwnership::new(Arc::clone(&removal), effect),
        };
        let result = removal.publish(|| {
            runtime.ensure_admitting()?;
            // The exact generation claims cleanup under the Fiber lock before Unloading.
            rsi_counters::observe!(Verification);
            if generation.retiring.load(Ordering::Acquire) {
                return Err(owner.stale());
            }
            publish(RegistrationPosition {
                position,
                id,
                removal: removal.clone(),
            })
        })?;
        Ok((result, lease))
    }
}
