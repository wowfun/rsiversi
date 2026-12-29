#![allow(clippy::wildcard_imports)] // This is one implementation partition of runtime.

use super::*;
use crate::Requirement;
use crate::plugin::LocalRequirement;

pub(super) struct PendingReportBuilder {
    report: PendingReport,
    maximum_entries: usize,
    bytes_left: usize,
}

impl PendingReportBuilder {
    pub(super) fn new(payloads: &PayloadLimits) -> Self {
        Self {
            report: PendingReport::default(),
            maximum_entries: payloads.maximum_diagnostic_entries,
            bytes_left: payloads.maximum_diagnostic_bytes,
        }
    }

    // Registration lends the declaration key. The worker has already built
    // an owned lookup key, reusable in either its binding or a retained reason.
    pub(super) fn portable<'a, K: Into<ServiceKey>>(
        &mut self,
        requirement: &Requirement,
        isolation: IsolationId,
        supply: Option<&'a SupplyEntry<ProviderBinding>>,
        key: K,
    ) -> Option<(K, &'a Arc<ProviderBinding>)> {
        let key_bytes = requirement.key.as_str().len();
        let Some(entry) = supply.filter(|entry| entry.visibility == SupplyVisibility::Active)
        else {
            self.push_with(key_bytes, || PendingReason::MissingService {
                service: key.into(),
                isolation,
            });
            return None;
        };
        let binding = &entry.binding;
        if binding.contract != requirement.contract || binding.version != requirement.version {
            // The validated payload policy fits two complete attempts plus identity.
            let bytes =
                key_bytes + requirement.contract.as_str().len() + binding.contract.as_str().len();
            self.push_with(bytes, || PendingReason::ContractMismatch {
                service: key.into(),
                expected: requirement.contract.clone(),
                expected_version: requirement.version,
                actual: binding.contract.clone(),
                actual_version: binding.version,
            });
            return None;
        }
        Some((key, binding))
    }

    pub(super) fn local<'a>(
        &mut self,
        requirement: &LocalRequirement,
        isolation: LocalIsolationId,
        supply: Option<&'a SupplyEntry<LocalBinding>>,
    ) -> Option<&'a Arc<LocalBinding>> {
        let Some(entry) = supply.filter(|entry| entry.visibility == SupplyVisibility::Active)
        else {
            self.push_with(requirement.key.len(), || PendingReason::MissingLocal {
                contract: requirement.key.into(),
                isolation,
            });
            return None;
        };
        Some(&entry.binding)
    }

    fn push_with(&mut self, bytes: usize, reason: impl FnOnce() -> PendingReason) {
        let report = &mut self.report;
        // At most one reason per declared requirement across both lanes.
        report.total_reasons += 1;
        if report.truncated {
            return;
        }
        rsi_counters::observe!(Budgets);
        if report.reasons.len() == self.maximum_entries || bytes > self.bytes_left {
            report.truncated = true;
            return;
        }
        self.bytes_left -= bytes;
        report.reasons.push(reason());
    }

    pub(super) fn finish(self) -> PendingReport {
        self.report
    }
}
