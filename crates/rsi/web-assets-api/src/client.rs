use crate::{
    Commit, CommitModules, ModuleGraphOffer, Observe, ObserveModules, Offer, malformed, operation,
};
use futures_util::StreamExt as _;
use rsi_api_protocol::{ApiClient, ApiError, ApiOutput, ApiStream, Result};
use std::sync::Arc;

/// Typed authority over one negotiated, authenticated connection.
#[derive(Clone, Debug)]
pub struct AssetsClient(Arc<dyn ApiClient>);
impl AssetsClient {
    /// Creates a typed proxy; availability is resolved when each operation is called.
    pub fn new(api: Arc<dyn ApiClient>) -> Self {
        Self(api)
    }
    async fn call(
        &self,
        commit: bool,
        modules: bool,
        request: &impl serde::Serialize,
    ) -> Result<ApiOutput> {
        let spec = operation(commit, modules);
        let input = self
            .0
            .input_budget(spec.class)
            .encode(request, spec.maximum_request_bytes)?;
        self.0.call(&spec, input).await
    }
    /// Acquires observation admission; its first offer already owns a complete lease.
    pub async fn observe(&self, request: &Observe) -> Result<AssetObservation> {
        request.validate()?;
        let ApiOutput::Stream(stream) = self.call(false, false, request).await? else {
            return Err(malformed());
        };
        Ok(AssetObservation { stream })
    }
    /// Consumes the exact pending offer once; a missing response is unresolved.
    pub async fn commit(&self, request: &Commit) -> Result<()> {
        request.validate()?;
        match self.call(true, false, request).await? {
            ApiOutput::Reply(reply)
                if reply.binary.is_none() && reply.json.as_bytes() == b"true" =>
            {
                Ok(())
            }
            _ => Err(ApiError::OutcomeUnknown),
        }
    }
    /// Acquires `WebModuleGraph` observation admission for a `/document/` tab.
    pub async fn observe_modules(
        &self,
        request: &ObserveModules,
    ) -> Result<ModuleGraphObservation> {
        request.validate()?;
        let ApiOutput::Stream(stream) = self.call(false, true, request).await? else {
            return Err(malformed());
        };
        Ok(ModuleGraphObservation { stream })
    }
    /// Consumes the exact pending `ModuleGraphOffer` once; a missing response is unresolved.
    pub async fn commit_modules(&self, request: &CommitModules) -> Result<()> {
        request.validate()?;
        match self.call(true, true, request).await? {
            ApiOutput::Reply(reply)
                if reply.binary.is_none() && reply.json.as_bytes() == b"true" =>
            {
                Ok(())
            }
            _ => Err(ApiError::OutcomeUnknown),
        }
    }
}
/// Dropping this stream releases remote generation ownership through the transport.
pub struct AssetObservation {
    stream: ApiStream,
}
impl AssetObservation {
    /// Receives one closed validated offer. EOF closes this ownership, even after a commit.
    pub async fn next(&mut self) -> Result<Offer> {
        let message = self.stream.next().await.ok_or(ApiError::Unavailable)??;
        if message.binary.is_some() {
            return Err(malformed());
        }
        let offer: Offer =
            serde_json::from_slice(message.json.as_bytes()).map_err(|_| malformed())?;
        offer.validate()?;
        Ok(offer)
    }
}

impl std::fmt::Debug for AssetObservation {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AssetObservation").finish_non_exhaustive()
    }
}

/// Dropping this stream releases remote `WebModuleGraph` leases (`displayed` and `pending`).
pub struct ModuleGraphObservation {
    stream: ApiStream,
}
impl ModuleGraphObservation {
    /// Receives one closed validated `ModuleGraphOffer`.
    pub async fn next(&mut self) -> Result<ModuleGraphOffer> {
        let message = self.stream.next().await.ok_or(ApiError::Unavailable)??;
        if message.binary.is_some() {
            return Err(malformed());
        }
        let offer: ModuleGraphOffer =
            serde_json::from_slice(message.json.as_bytes()).map_err(|_| malformed())?;
        offer.validate()?;
        Ok(offer)
    }
}

impl std::fmt::Debug for ModuleGraphObservation {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ModuleGraphObservation")
            .finish_non_exhaustive()
    }
}
