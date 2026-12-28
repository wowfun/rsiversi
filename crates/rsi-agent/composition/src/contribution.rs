//! Exact registration lifecycle for one unpublished execution catalog.

use super::stage::{Registrar, Stage};
use rsi_agent_composition_protocol::{
    ContributionCatalog, ContributionError, ContributionRegistrar, ContributionRegistration,
    ContributionResult, MAXIMUM_AGENT_CONTRIBUTIONS,
};
use rsi_agent_session_protocol::ContributionId;
use rsi_meta::{MetaError, RegistrationContext, RegistrationLease, RegistrationPosition};
use std::{collections::BTreeMap, sync::Arc};

#[derive(Debug)]
pub(super) struct Entry {
    token: Arc<()>,
    contribution: ContributionRegistration,
    position: RegistrationPosition,
}

type Entries = BTreeMap<ContributionId, Entry>;
pub(super) type ContributionStage = Stage<Entries>;

impl ContributionStage {
    pub(super) fn seal(&mut self) -> ContributionResult<ContributionCatalog> {
        let entries = self.close().ok_or(ContributionError::Closed)?;
        ContributionCatalog::freeze(
            entries
                .into_values()
                .map(|entry| (entry.contribution, entry.position))
                .collect(),
        )
    }
}

impl ContributionRegistrar for Registrar<Entries> {
    fn register(
        &self,
        context: &RegistrationContext,
        contribution: ContributionRegistration,
    ) -> ContributionResult<RegistrationLease> {
        if rsi_counters::observe!(Verification, context.runtime_identity() != self.runtime) {
            return Err(ContributionError::RegistrationUnavailable);
        }
        let state = self.state.upgrade().ok_or(ContributionError::Closed)?;
        let id = contribution.id().clone();
        let undo_id = id.clone();
        let token = Arc::new(());
        let undo_token = token.clone();
        let owner = self.state.clone();
        let mut contribution = Some(contribution);
        let mut admission_error = None;
        let result = context.register(
            "withdraw Agent execution contribution",
            move || {
                let removed = owner.upgrade().and_then(|owner| {
                    let mut state = owner.lock().expect("contribution stage poisoned");
                    let entries = state.as_mut()?;
                    if entries
                        .get(&undo_id)
                        .is_some_and(|entry| Arc::ptr_eq(&entry.token, &undo_token))
                    {
                        entries.remove(&undo_id)
                    } else {
                        None
                    }
                });
                drop(removed);
                Ok(())
            },
            |position| {
                let mut state = state.lock().expect("contribution stage poisoned");
                let result = state
                    .as_mut()
                    .ok_or(ContributionError::Closed)
                    .and_then(|entries| {
                        let count = entries.len();
                        let slot = match entries.entry(id) {
                            std::collections::btree_map::Entry::Occupied(existing) => {
                                return Err(ContributionError::Duplicate(existing.key().clone()));
                            }
                            std::collections::btree_map::Entry::Vacant(slot) => slot,
                        };
                        if rsi_counters::observe!(Budgets, count >= MAXIMUM_AGENT_CONTRIBUTIONS) {
                            return Err(ContributionError::Capacity);
                        }
                        slot.insert(Entry {
                            token,
                            contribution: contribution.take().expect("one registration"),
                            position,
                        });
                        Ok(())
                    });
                result.map_err(|error| {
                    let message = error.to_string();
                    admission_error = Some(error);
                    MetaError::InvalidInput(message)
                })
            },
        );
        result
            .map(|((), lease)| lease)
            .map_err(|_| admission_error.unwrap_or(ContributionError::RegistrationUnavailable))
    }
}
