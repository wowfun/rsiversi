use crate::{
    ApiError, ApiStream, AuthenticatedDevice, ByteBudget, ByteReservation, IngressPrincipal,
    MAXIMUM_API_BYTES, OperationClass, OperationEffect, OperationId, Result, RetainedBytes,
};
use async_trait::async_trait;
use futures_util::future::BoxFuture;
use rsi_meta_contract::LocalContract;
use serde::{Deserialize, Serialize};
use std::{fmt, sync::Arc};
use tokio_util::sync::CancellationToken;

/// Request body representation selected by the operation owner.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RequestEncoding {
    /// Closed domain JSON, decoded by Rust at its owning boundary.
    Json,
    /// Bounded binary source with no domain JSON envelope.
    Binary,
}

/// Caller authority selected by the registered operation owner.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OperationAccess {
    /// Any authenticated device or trusted local caller.
    Authenticated,
    /// Authenticated callers with their original credential identity, including browser cookies.
    Credential,
    /// Trusted local callers only; device credentials grant no authority.
    Local,
}

impl OperationAccess {
    /// Checks the trusted transport origin, never an untrusted request field.
    /// `CallOrigin::Ingress` is default-denied across all standard API operations;
    /// admitted ingress submissions use dedicated Session-owned local contracts.
    pub fn permits(self, origin: &CallOrigin) -> bool {
        match self {
            Self::Local => matches!(origin, CallOrigin::Local),
            Self::Credential | Self::Authenticated => {
                matches!(origin, CallOrigin::Local | CallOrigin::Device(_))
            }
        }
    }
}

/// Immutable dispatch and resource policy registered by a domain plugin.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OperationSpec {
    /// Exact owning DTO, codec and semantic model contract.
    pub protocol: crate::ProtocolDescriptor,
    /// Exact owning domain, operation name and version.
    pub id: OperationId,
    /// Caller authority required before acquiring a resource lane.
    pub access: OperationAccess,
    /// Resource lane selected by this registered operation.
    pub class: OperationClass,
    /// Whether admitted work survives response-waiter cancellation.
    pub effect: OperationEffect,
    /// Request representation accepted at the transport boundary.
    pub encoding: RequestEncoding,
    /// Maximum retained input bytes, admitted before allocation.
    pub maximum_request_bytes: usize,
    /// Maximum finite response or individual stream item bytes.
    pub maximum_response_bytes: usize,
}

impl OperationSpec {
    /// Rejects contradictory ownership or impossible configured reservations.
    pub fn validate(&self) -> Result<()> {
        rsi_counters::observe!(Verification);
        self.protocol.validate()?;
        if rsi_counters::observe!(Budgets, self.maximum_request_bytes > MAXIMUM_API_BYTES)
            || rsi_counters::observe!(Budgets, self.maximum_response_bytes > MAXIMUM_API_BYTES)
        {
            return Err(ApiError::Invalid(
                "operation bytes exceed the 64 MiB API ceiling".into(),
            ));
        }
        if self.class == OperationClass::Subscription && self.effect != OperationEffect::Read {
            return Err(ApiError::Invalid(
                "subscriptions must be read operations".into(),
            ));
        }
        if self.class == OperationClass::Control
            && (self.maximum_request_bytes > 128 * 1024
                || self.maximum_response_bytes > 128 * 1024
                || self.encoding != RequestEncoding::Json)
        {
            return Err(ApiError::Invalid(
                "controls require JSON and at most 128 KiB per payload".into(),
            ));
        }
        Ok(())
    }
}

/// Trusted origin supplied by connection authentication, never decoded from a body.
#[derive(Clone, Debug)]
pub enum CallOrigin {
    /// Explicit trusted process-local or same-user transport use.
    Local,
    /// Authenticated device identity for per-device admission.
    Device(AuthenticatedDevice),
    /// Non-owner, revocable ingress identity for operator-admitted external routes.
    Ingress(IngressPrincipal),
}

impl CallOrigin {
    /// Returns the revocation token for revocable origins (`Device` or `Ingress`).
    #[must_use]
    pub const fn revoked_token(&self) -> Option<&CancellationToken> {
        match self {
            Self::Local => None,
            Self::Device(device) => Some(&device.revoked),
            Self::Ingress(ingress) => Some(&ingress.revoked),
        }
    }

    /// True when this origin carries a cancelled revocation token.
    #[must_use]
    pub fn is_revoked(&self) -> bool {
        self.revoked_token()
            .is_some_and(CancellationToken::is_cancelled)
    }

    /// True when this origin is an external non-owner ingress principal.
    #[must_use]
    pub const fn is_ingress(&self) -> bool {
        matches!(self, Self::Ingress(_))
    }
}

/// Invocation context supplied to a domain handler after admission.
#[derive(Clone, Debug)]
pub struct ApiContext {
    /// Authenticated caller used for domain-specific ownership policy.
    pub origin: CallOrigin,
    /// Original credential when browser admission substituted a shared domain principal.
    pub credential_id: Option<crate::DeviceId>,
    /// Registration retirement signal; mutation ownership is independent of waiter drop.
    pub retiring: CancellationToken,
}

impl ApiContext {
    /// Resolves the original authenticated credential for an owner-only action.
    pub fn credential_origin(&self) -> CallOrigin {
        match (&self.origin, &self.credential_id) {
            (CallOrigin::Device(device), Some(id)) => CallOrigin::Device(AuthenticatedDevice {
                id: id.clone(),
                revoked: device.revoked.clone(),
            }),
            _ => self.origin.clone(),
        }
    }
}

/// Response admission transferred to a handler before finite work begins.
#[derive(Debug)]
pub enum ApiResponseCapacity {
    /// Reserved mutation/receiving storage or measured read delivery capacity.
    Finite(FiniteResponseCapacity),
    /// Each item admits encoded storage before allocation. Domain materialization
    /// and typed retention require independent admission at their owning boundary.
    Subscription {
        /// Retention budget shared by all subscriptions in this dispatcher.
        budget: ByteBudget,
        /// Registered maximum for one complete item, including binary bytes.
        maximum: usize,
    },
}

impl ApiResponseCapacity {
    /// Transfers finite admission without changing its reservation or measurement policy.
    /// Subscription capacity is a handler-contract error, rejected before domain work.
    pub fn into_finite(self) -> Result<FiniteResponseCapacity> {
        match self {
            Self::Finite(capacity) => Ok(capacity),
            Self::Subscription { .. } => Err(ApiError::Backend(
                "finite handler requires finite response admission".into(),
            )),
        }
    }
}

/// Finite response storage. Reads admit exact payload storage in a single
/// encoding pass via `ByteAccumulator`; mutations and incoming responses can
/// carry an already acquired maximum.
#[derive(Debug)]
pub enum FiniteResponseCapacity {
    /// Ownership acquired before work or reception starts.
    Reserved(ByteReservation),
    /// Per-response ceiling and shared pool, without speculative allocation.
    Measured {
        /// Shared retained-response pool.
        budget: ByteBudget,
        /// Remaining maximum, including binary and JSON storage.
        maximum: usize,
    },
}
impl From<ByteReservation> for FiniteResponseCapacity {
    fn from(value: ByteReservation) -> Self {
        Self::Reserved(value)
    }
}
impl FiniteResponseCapacity {
    /// Acquires the entire remaining ceiling before unknown-length reception.
    pub fn reserve(self) -> Result<ByteReservation> {
        rsi_counters::observe!(Budgets);
        match self {
            Self::Reserved(reservation) => Ok(reservation),
            Self::Measured { budget, maximum } => budget.reserve(maximum),
        }
    }
    /// Admits a known binary part and removes it from the remaining response ceiling.
    pub fn split(&mut self, bytes: usize) -> Result<ByteReservation> {
        match self {
            Self::Reserved(reservation) => reservation.split(bytes),
            Self::Measured { budget, maximum } => {
                if bytes > *maximum {
                    return Err(ApiError::Invalid("split exceeds response maximum".into()));
                }
                let reservation = budget.reserve(bytes)?;
                *maximum -= bytes;
                Ok(reservation)
            }
        }
    }
    /// Encodes JSON in a single pass under bounded byte admission.
    pub fn encode<T: serde::Serialize + ?Sized>(self, value: &T) -> Result<RetainedBytes> {
        match self {
            Self::Reserved(reservation) => reservation.encode(value),
            Self::Measured { budget, maximum } => budget.encode(value, maximum),
        }
    }
    /// Admits a known payload before copying it into retained response storage.
    pub fn copy(self, bytes: &[u8]) -> Result<RetainedBytes> {
        match self {
            Self::Reserved(reservation) => reservation.copy(bytes),
            Self::Measured { budget, maximum } => {
                rsi_counters::observe!(Budgets);
                if bytes.len() > maximum {
                    return Err(ApiError::Invalid("payload exceeds response maximum".into()));
                }
                budget.copy(bytes)
            }
        }
    }
}

/// JSON metadata and optional binary bytes, each retaining its own budget owner.
#[derive(Clone, Debug)]
pub struct ApiMessage {
    /// Exact Rust-encoded domain JSON.
    pub json: RetainedBytes,
    /// Optional binary body described by the JSON metadata.
    pub binary: Option<RetainedBytes>,
}
impl ApiMessage {
    /// Returns total encoded payload bytes without releasing either owner.
    pub fn encoded_len(&self) -> usize {
        self.json
            .len()
            .saturating_add(self.binary.as_ref().map_or(0, RetainedBytes::len))
    }
}

/// One finite reply or one owned subscription.
pub enum ApiOutput {
    /// Finite data whose byte owners survive completion of the call slot.
    Reply(ApiMessage),
    /// Stream whose work/admission lasts until termination or drop.
    Stream(ApiStream),
}
impl fmt::Debug for ApiOutput {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Reply(message) => formatter.debug_tuple("Reply").field(message).finish(),
            Self::Stream(_) => formatter.write_str("Stream(..)"),
        }
    }
}

/// Domain-owned request decoder and behavior, independent of a wire adapter.
#[async_trait]
pub trait ApiHandler: fmt::Debug + Send + Sync + 'static {
    /// Uses the supplied reservation for finite work, or reserves before each stream item.
    async fn invoke(
        &self,
        context: ApiContext,
        input: RetainedBytes,
        output: ApiResponseCapacity,
    ) -> Result<ApiOutput>;
}

/// An admitted operation whose resource owner transfers into its invocation.
pub trait ApiInvocation: fmt::Debug + Send + 'static {
    /// Returns the exact registered resource and request contract.
    fn spec(&self) -> &OperationSpec;
    /// Clones the input lane's budget so adapters reserve before receiving bytes.
    fn input_budget(&self) -> ByteBudget;
    /// Registration retirement signal for cancelling incomplete request-body reception.
    fn retiring(&self) -> CancellationToken;
    /// Retains quota through transport delivery without pinning domain work.
    fn retain_admission(&self) -> ApiAdmission;
    /// Transfers work ownership now, before its returned response waiter is polled.
    fn invoke(self: Box<Self>, input: RetainedBytes) -> BoxFuture<'static, Result<ApiOutput>>;
}

/// A transport-held class/device admission lease, independent of domain retirement.
#[derive(Clone)]
pub struct ApiAdmission(Arc<dyn fmt::Debug + Send + Sync>);
impl ApiAdmission {
    /// Wraps the dispatcher's quota owner for retention by an admitted transport.
    pub fn new(owner: Arc<impl fmt::Debug + Send + Sync + 'static>) -> Self {
        Self(owner)
    }
}
impl fmt::Debug for ApiAdmission {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("ApiAdmission")
            .field("holders", &Arc::strong_count(&self.0))
            .finish_non_exhaustive()
    }
}

/// Transport-independent lookup and admission for trusted connections.
pub trait ApiDispatch: fmt::Debug + Send + Sync + 'static {
    /// Admits using registered metadata and an authenticated origin.
    fn admit(
        &self,
        operation: &crate::OperationCall,
        origin: CallOrigin,
    ) -> Result<Box<dyn ApiInvocation>> {
        rsi_counters::observe!(Verification);
        self.admit_with_browser_owner(operation, origin, None)
    }
    /// Admits once, selecting the shared browser principal only for operations that use it.
    fn admit_with_browser_owner(
        &self,
        operation: &crate::OperationCall,
        origin: CallOrigin,
        browser_owner: Option<crate::DeviceId>,
    ) -> Result<Box<dyn ApiInvocation>>;
    /// Borrows a lane pool without admitting or executing an operation.
    fn input_budget(&self, class: OperationClass) -> ByteBudget;
    /// Reads current policy after access checking; denied keys are unknown.
    /// Callers must still invoke `admit` to execute the operation.
    fn operation(&self, key: &crate::OperationKey, origin: &CallOrigin) -> Result<OperationSpec>;
    /// Returns current contracts, or a lookup/shutdown error rather than an empty catalog.
    fn operations(&self) -> Result<Vec<OperationSpec>>;
}

/// Domain-registration lifetime implemented by a registry provider.
#[async_trait]
pub trait RegistrationControl: fmt::Debug + Send + Sync + 'static {
    /// Fences new work immediately and cancels read/stream owners.
    fn retire(&self);
    /// Waits for already owned work to settle.
    async fn drain(&self);
}

/// Unique effect lease for a domain's registered operation.
#[derive(Debug)]
pub struct ApiRegistration(Arc<dyn RegistrationControl>);
impl ApiRegistration {
    /// Constructs a lease from its registry-owned retirement authority.
    pub fn new(control: Arc<dyn RegistrationControl>) -> Self {
        Self(control)
    }
    /// Retires immediately, then drains work before the domain's dependencies retire.
    pub async fn close(self) {
        let control = self.0.clone();
        drop(self);
        control.drain().await;
    }
}
impl Drop for ApiRegistration {
    fn drop(&mut self) {
        self.0.retire();
    }
}

/// Write-only operation registration used by ordinary domain plugins.
pub trait ApiRegistrar: fmt::Debug + Send + Sync + 'static {
    /// Registers one validated descriptor until its effect lease retires.
    fn register(
        &self,
        spec: OperationSpec,
        handler: Arc<dyn ApiHandler>,
    ) -> Result<ApiRegistration>;
}

/// Nominal Local contract for domain registration.
#[derive(Debug)]
pub struct ApiRegistrarContract;
impl LocalContract for ApiRegistrarContract {
    const KEY: &'static str = "rsi.api.registrar";
    type Service = dyn ApiRegistrar;
}
/// Nominal Local contract for transport admission and dispatch.
#[derive(Debug)]
pub struct ApiDispatchContract;
impl LocalContract for ApiDispatchContract {
    const KEY: &'static str = "rsi.api.dispatch";
    type Service = dyn ApiDispatch;
}
