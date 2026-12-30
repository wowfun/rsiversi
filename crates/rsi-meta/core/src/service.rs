use crate::{ContractId, ContractVersion, IsolationId, ServiceKey, SupplyId};
use rsi_counters::Mutex;
use std::sync::Arc;

mod admission;
mod call;
mod channel;
mod invocation;
mod message;
mod message_admission;
mod message_scheduler;
mod message_waiter;

pub(crate) use admission::{AdmissionLease, LeaseGuard};
pub(crate) use call::CallLease;
pub use call::{CancellationObserver, Capability, CapabilityCall};
pub(crate) use channel::ResponseMessage;
pub use channel::{ProviderChannel, ServiceEndpoint};
pub use invocation::{CallerView, InvocationContext};
pub(crate) use message::BufferedMessage;
pub use message::Message;
pub(crate) use message_admission::BufferedMessageAdmission;
pub(crate) use message_waiter::MessageChannel;

#[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub(crate) struct ServiceSlot {
    pub key: ServiceKey,
    pub isolation: IsolationId,
}

#[derive(Debug)]
pub(crate) struct ProviderBinding {
    pub supply: SupplyId,
    pub slot: Arc<ServiceSlot>,
    pub contract: ContractId,
    pub version: ContractVersion,
    // Withdrawal takes the endpoint only after `lease` is closed and
    // drained. Each cloned endpoint is therefore protected by the CallDriver's
    // corresponding provider LeaseGuard after this mutex is released.
    pub endpoint: Mutex<Option<Arc<dyn ServiceEndpoint>>>,
    pub lease: Arc<AdmissionLease>,
}
