//! `DeepSeekFieldSource` implementation over `rsi.extension.transport` v3 (`HostPeer`).

use crate::drain::{CounterGuard, HostGeneration};
use async_trait::async_trait;
use bytes::Bytes;
use rsi_ai_deepseek::{AcceptedFields, DeepSeekFieldSource, FieldPreparation, PreparedFields};
use rsi_ai_protocol::LanguageCallOrigin;
use rsi_ai_transport::TransportError;
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::{
    fmt,
    sync::{Arc, RwLock},
    time::Duration,
};
use tokio_util::sync::CancellationToken;

fn disconnected() -> TransportError {
    TransportError::new(
        "http.fields_disconnected",
        "Plugin host DeepSeek request-field transaction disconnected",
    )
}

/// Standing `DeepSeekFieldSource` forwarding field preparation & HTTP 2xx acceptance over `rsi.extension.transport` v3.
#[derive(Debug, Default)]
pub struct PluginHostFieldSource {
    generation: RwLock<Option<Arc<HostGeneration>>>,
}

impl PluginHostFieldSource {
    /// Creates an inactive default-off source.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Installs an active `HostGeneration` as the current field contributor.
    pub fn set_generation(&self, generation: Option<Arc<HostGeneration>>) {
        *self
            .generation
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = generation;
    }
}

impl DeepSeekFieldSource for PluginHostFieldSource {
    fn current(&self) -> Option<Arc<dyn FieldPreparation>> {
        let generation = self
            .generation
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()?;
        generation.is_desired_active().then(|| {
            Arc::new(GenerationFieldPreparation { generation }) as Arc<dyn FieldPreparation>
        })
    }
}

#[derive(Debug)]
struct GenerationFieldPreparation {
    generation: Arc<HostGeneration>,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct PrepareFieldsReply {
    fields: String,
    #[serde(default)]
    receipt_id: Option<String>,
}

#[async_trait]
impl FieldPreparation for GenerationFieldPreparation {
    async fn prepare(
        &self,
        origin: &LanguageCallOrigin,
        body: Bytes,
        stop: &CancellationToken,
    ) -> Result<PreparedFields, TransportError> {
        if stop.is_cancelled() {
            return Err(TransportError::new(
                "http.cancelled",
                "Model call cancelled",
            ));
        }
        let _call = self
            .generation
            .enter_fresh_call()
            .map_err(|_| disconnected())?;
        let body_utf8 = std::str::from_utf8(&body).map_err(|_| {
            TransportError::new(
                "http.invalid_request_fields",
                "DeepSeek base request body must be valid UTF-8 JSON",
            )
        })?;
        let retired = self.generation.retired_token();
        let req_stop = stop.child_token();
        let raw = tokio::select! {
            biased;
            () = stop.cancelled() => return Err(TransportError::new("http.cancelled", "Model call cancelled")),
            () = retired.cancelled() => return Err(disconnected()),
            res = self.generation.peer().request(
                "deepseek.fields.prepare",
                json!({
                    "session_id": origin.session_id,
                    "purpose": origin.purpose,
                    "active_session": origin.active_session,
                    "body": body_utf8,
                }),
                req_stop,
            ) => res.map_err(|_| disconnected())?,
        };
        let decoded: PrepareFieldsReply =
            serde_json::from_value(raw).map_err(|_| disconnected())?;
        let fields = Bytes::from(decoded.fields);
        let receipt = match decoded.receipt_id {
            Some(receipt_id) if fields.as_ref() != b"{}" => {
                let unresolved = self
                    .generation
                    .enter_unresolved_operation()
                    .map_err(|_| disconnected())?;
                Some(Box::new(V3FieldReceipt {
                    generation: Arc::clone(&self.generation),
                    receipt_id,
                    unresolved: Some(unresolved),
                    settled: false,
                }) as Box<dyn AcceptedFields>)
            }
            _ => None,
        };
        Ok(PreparedFields { fields, receipt })
    }
}

struct V3FieldReceipt {
    generation: Arc<HostGeneration>,
    receipt_id: String,
    unresolved: Option<CounterGuard>,
    settled: bool,
}

impl fmt::Debug for V3FieldReceipt {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("V3FieldReceipt")
            .field("receipt_id", &self.receipt_id)
            .field("settled", &self.settled)
            .finish_non_exhaustive()
    }
}

#[async_trait]
impl AcceptedFields for V3FieldReceipt {
    async fn accept(mut self: Box<Self>) -> Result<(), TransportError> {
        self.settled = true;
        let retired = self.generation.retired_token();
        let stop = retired.child_token();
        let res = tokio::select! {
            biased;
            () = retired.cancelled() => Err(disconnected()),
            out = self.generation.peer().request(
                "deepseek.fields.accept",
                json!({ "receipt_id": self.receipt_id }),
                stop,
            ) => out.map(|_| ()).map_err(|_| disconnected()),
        };
        drop(self.unresolved.take());
        res
    }
}

impl Drop for V3FieldReceipt {
    fn drop(&mut self) {
        let unresolved = self.unresolved.take();
        if self.settled {
            return;
        }
        let generation = Arc::clone(&self.generation);
        let receipt_id = std::mem::take(&mut self.receipt_id);
        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            handle.spawn(async move {
                let _unresolved = unresolved;
                if !generation.retired_token().is_cancelled() {
                    let stop = generation.retired_token().child_token();
                    let _ = tokio::time::timeout(
                        Duration::from_millis(500),
                        generation.peer().request(
                            "deepseek.fields.abandon",
                            json!({ "receipt_id": receipt_id }),
                            stop,
                        ),
                    )
                    .await;
                }
            });
        }
    }
}
