//! Lifecycle adapter for one unpublished domain catalog. No callback runs under this lock.

use super::stage::{Registrar, Stage};
use rsi_agent_composition_protocol::{
    DomainBinding, DomainCatalog, DomainCatalogBuilder, DomainError, DomainRegistrar,
    DomainRegistration,
};
use rsi_meta::{MetaError, RegistrationContext, RegistrationLease, RegistrationPosition};
use std::{
    collections::BTreeMap,
    sync::{Arc, OnceLock},
};

#[derive(Debug, Default)]
pub(super) struct State {
    builder: DomainCatalogBuilder,
    positions: BTreeMap<String, (DomainBinding, RegistrationPosition)>,
}

pub(super) type DomainStage = Stage<State>;

impl DomainStage {
    pub(super) fn seal(
        &mut self,
        seed: &[rsi_agent_session_protocol::DomainSnapshot],
        base: &[DomainRegistration],
    ) -> Result<DomainCatalog, DomainError> {
        let State {
            mut builder,
            positions,
        } = self.close().ok_or(DomainError::Closed)?;
        for (binding, position) in positions.into_values() {
            if !position.is_admitting() {
                builder.withdraw(&binding);
            }
        }
        for definition in base {
            builder.register(definition.clone())?;
        }
        builder.retain_permission(seed)?;
        builder.retain_plugin_records(seed)?;
        builder.finish()
    }
}

impl DomainRegistrar for Registrar<State> {
    fn register(
        &self,
        context: &RegistrationContext,
        definition: DomainRegistration,
    ) -> Result<(DomainBinding, RegistrationLease), DomainError> {
        if rsi_counters::observe!(Verification, context.runtime_identity() != self.runtime) {
            return Err(DomainError::RegistrationUnavailable);
        }
        let state = self.state.upgrade().ok_or(DomainError::Closed)?;
        let slot = Arc::new(OnceLock::<DomainBinding>::new());
        let undo_slot = slot.clone();
        let owner = self.state.clone();
        let mut admission_error = None;
        let result = context.register(
            "withdraw Agent domain definition",
            move || {
                if let (Some(owner), Some(binding)) = (owner.upgrade(), undo_slot.get()) {
                    let mut state = owner.lock().expect("domain stage poisoned");
                    if let Some(entries) = state.as_mut()
                        && entries.builder.withdraw(binding)
                    {
                        entries.positions.remove(binding.identity().id());
                    }
                }
                Ok(())
            },
            |position| {
                let mut state = state.lock().expect("domain stage poisoned");
                let result = state
                    .as_mut()
                    .ok_or(DomainError::Closed)
                    .and_then(|entries| {
                        let binding = entries.builder.register(definition)?;
                        entries
                            .positions
                            .insert(binding.identity().id().into(), (binding.clone(), position));
                        slot.set(binding.clone()).expect("one Domain registration");
                        Ok(binding)
                    });
                result.map_err(|error| {
                    let diagnostic = error.to_string();
                    admission_error = Some(error);
                    MetaError::InvalidInput(diagnostic)
                })
            },
        );
        result.map_err(|_| admission_error.unwrap_or(DomainError::RegistrationUnavailable))
    }
}
