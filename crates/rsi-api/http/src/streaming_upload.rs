//! Streaming `POST /api/v2/media/publish-file` HTTP handler with Host and per-device quotas.

use crate::{
    delivery::Delivery,
    policy::one,
    server::{Body, State, full},
};
use http::{HeaderMap, Response};
use http_body_util::BodyExt;
use hyper::body::Incoming;
use rsi_api_protocol::{
    API_WIRE_VERSION_STR, ApiAdmission, ApiContext, ApiError, CallOrigin,
    DEVICE_STREAMING_UPLOAD_SLOTS, DeviceId, FiniteResponseCapacity, HOST_STREAMING_UPLOAD_SLOTS,
    MAXIMUM_STREAMING_UPLOAD_BYTES, OperationClass, Result, STREAMING_UPLOAD_CHUNK_BYTES,
    StreamingUploadMetadata,
};
use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio_util::sync::CancellationToken;

#[derive(Debug, Default)]
pub(crate) struct UploadQuotas {
    inner: Mutex<QuotaState>,
}

#[derive(Debug, Default)]
struct QuotaState {
    host_active: usize,
    devices: BTreeMap<DeviceId, usize>,
}

#[derive(Debug)]
struct UploadLease {
    quotas: Arc<UploadQuotas>,
    device: Option<DeviceId>,
}

impl Drop for UploadLease {
    fn drop(&mut self) {
        rsi_counters::observe!(Locking);
        let mut guard = self
            .quotas
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.host_active -= 1;
        if let Some(ref id) = self.device {
            let count = guard
                .devices
                .get_mut(id)
                .expect("active upload device owns counter");
            *count -= 1;
            if *count == 0 {
                guard.devices.remove(id);
            }
        }
    }
}

impl UploadQuotas {
    fn admit(self: &Arc<Self>, credential_origin: &CallOrigin) -> Result<Arc<UploadLease>> {
        rsi_counters::observe!(Verification);
        rsi_counters::observe!(Locking);
        let mut guard = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if guard.host_active >= HOST_STREAMING_UPLOAD_SLOTS {
            return Err(ApiError::Capacity);
        }
        let device = match credential_origin {
            CallOrigin::Local => None,
            CallOrigin::Ingress(_) => return Err(ApiError::Unauthorized),
            CallOrigin::Device(dev) => {
                if guard
                    .devices
                    .get(&dev.id)
                    .is_some_and(|&active| active >= DEVICE_STREAMING_UPLOAD_SLOTS)
                {
                    return Err(ApiError::Capacity);
                }
                *guard.devices.entry(dev.id.clone()).or_default() += 1;
                Some(dev.id.clone())
            }
        };
        guard.host_active += 1;
        Ok(Arc::new(UploadLease {
            quotas: self.clone(),
            device,
        }))
    }
}

fn decode_upload_name(raw: &str) -> Result<String> {
    if raw.is_empty() || rsi_counters::observe!(Budgets, raw.len() > 1024) {
        return Err(ApiError::Invalid("invalid X-Rsi-Upload-Name header".into()));
    }
    let bytes = raw.as_bytes();
    let mut decoded = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            if i + 2 >= bytes.len() {
                return Err(ApiError::Invalid(
                    "malformed percent encoding in upload name".into(),
                ));
            }
            rsi_counters::observe!(Encoding);
            let hex_str = std::str::from_utf8(&bytes[i + 1..i + 3])
                .map_err(|_| ApiError::Invalid("invalid percent encoding".into()))?;
            let byte = u8::from_str_radix(hex_str, 16)
                .map_err(|_| ApiError::Invalid("invalid percent encoding".into()))?;
            decoded.push(byte);
            i += 3;
        } else {
            decoded.push(bytes[i]);
            i += 1;
        }
    }
    rsi_counters::observe!(Encoding);
    String::from_utf8(decoded)
        .map_err(|_| ApiError::Invalid("upload filename must be UTF-8".into()))
}

#[allow(clippy::too_many_lines)]
pub(crate) async fn handle(
    state: &State,
    headers: &HeaderMap,
    mut body: Incoming,
    connection: &Delivery,
) -> Result<Response<Body>> {
    let handler = state
        .streaming_upload
        .as_ref()
        .ok_or(ApiError::Unavailable)?;
    let caller = state.access.authenticate(headers)?;
    rsi_counters::observe!(Verification);
    if one(headers, "x-rsi-host-epoch")? != Some(state.epoch.as_str()) {
        return Err(ApiError::EpochStale);
    }
    if one(headers, "x-rsi-wire-version")? != Some(API_WIRE_VERSION_STR) {
        return Err(ApiError::Unavailable);
    }
    if one(headers, "content-type")? != Some("application/octet-stream")
        || one(headers, "content-encoding")?.is_some()
    {
        return Err(ApiError::Invalid(
            "streaming file upload requires application/octet-stream".into(),
        ));
    }
    let raw_name = one(headers, "x-rsi-upload-name")?
        .ok_or_else(|| ApiError::Invalid("missing X-Rsi-Upload-Name header".into()))?;
    let file_name = decode_upload_name(raw_name)?;
    let content_length = one(headers, "content-length")?
        .map(|v| {
            v.parse::<u64>()
                .map_err(|_| ApiError::Invalid("invalid content length".into()))
        })
        .transpose()?;
    if content_length
        .is_some_and(|len| rsi_counters::observe!(Budgets, len > MAXIMUM_STREAMING_UPLOAD_BYTES))
    {
        return Err(ApiError::Invalid(
            "file upload exceeds 32 MiB maximum".into(),
        ));
    }

    let mut origin = caller.origin;
    let mut credential_id = None;
    if !headers.contains_key(http::header::AUTHORIZATION)
        && let CallOrigin::Device(ref mut device) = origin
    {
        let owner = state.browser_principal().await?;
        credential_id = Some(std::mem::replace(&mut device.id, owner));
    }
    let context = ApiContext {
        origin,
        credential_id,
        retiring: CancellationToken::new(),
    };
    let lease = state.upload_quotas.admit(&context.credential_origin())?;
    connection.admit(ApiAdmission::new(lease));

    let output = FiniteResponseCapacity::Reserved(
        state
            .dispatch
            .input_budget(OperationClass::Data)
            .reserve(1024)?,
    );
    let mut sink = handler
        .begin(
            context,
            StreamingUploadMetadata {
                file_name,
                content_length,
            },
            output,
        )
        .await?;

    let mut total = 0_u64;
    loop {
        let chunk_deadline = state.execution.deadline_after(Duration::from_mins(1));
        let next = tokio::select! {
            biased;
            () = caller.revoked.cancelled() => return Err(ApiError::Unauthorized),
            frame = chunk_deadline.timeout(body.frame()) => {
                frame.map_err(|_| ApiError::Invalid("upload stalled beyond 60s deadline".into()))?
            }
        };
        let Some(frame) = next else {
            break;
        };
        let bytes = frame
            .map_err(|_| ApiError::Invalid("incomplete upload body".into()))?
            .into_data()
            .map_err(|_| ApiError::Invalid("upload trailers are not supported".into()))?;
        if bytes.is_empty() {
            continue;
        }
        total = total
            .checked_add(bytes.len() as u64)
            .ok_or_else(|| ApiError::Invalid("upload length overflow".into()))?;
        rsi_counters::observe!(Budgets);
        if total > MAXIMUM_STREAMING_UPLOAD_BYTES {
            return Err(ApiError::Invalid(
                "file upload exceeds 32 MiB maximum".into(),
            ));
        }
        for slice in bytes.chunks(STREAMING_UPLOAD_CHUNK_BYTES) {
            if caller.revoked.is_cancelled() {
                return Err(ApiError::Unauthorized);
            }
            sink.write_chunk(slice).await?;
        }
    }
    if content_length.is_some_and(|declared| declared != total) {
        return Err(ApiError::Invalid("incomplete upload body".into()));
    }
    let committed = sink.finish().await.map_err(|err| match err {
        ApiError::Backend(_) => err.after_dispatch(true),
        other => other,
    })?;
    let length = committed.len();
    let mut response = Response::new(full(committed.into_bytes()));
    response.headers_mut().insert(
        "content-type",
        http::HeaderValue::from_static("application/json"),
    );
    response
        .headers_mut()
        .insert("content-length", http::HeaderValue::from(length));
    Ok(response)
}
