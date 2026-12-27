//! Single-range delivery without buffering a whole file or minting a signed URL.

use crate::{
    delivery::Delivery,
    policy::one,
    server::{Body, State, full},
};
use bytes::Bytes;
use http::{Method, Request, Response, StatusCode, header};
use http_body_util::{BodyExt, StreamBody};
use hyper::body::{Body as _, Frame, Incoming};
use rsi_api_protocol::{ApiAdmission, ApiError, CallOrigin, Result, StreamingDownload};
use std::{io, ops::Range, sync::Arc};
use tokio_util::sync::CancellationToken;

const CHUNK: usize = 64 * 1024;

fn window(raw: &str, size: u64) -> Option<Range<u64>> {
    let (start, end) = raw.strip_prefix("bytes=")?.split_once('-')?;
    let decimal = |text: &str| {
        text.bytes()
            .all(|b| b.is_ascii_digit())
            .then(|| text.parse::<u64>().ok())
            .flatten()
    };
    let span = if start.is_empty() {
        size.saturating_sub(decimal(end)?)..size
    } else {
        let start = decimal(start)?;
        let limit = if end.is_empty() {
            size
        } else {
            decimal(end)?.saturating_add(1).min(size)
        };
        start..limit
    };
    (!span.is_empty()).then_some(span)
}

fn body(
    mut file: Box<dyn StreamingDownload>,
    range: Range<u64>,
    revoked: CancellationToken,
) -> Body {
    let stream = async_stream::try_stream! {
        let mut offset = range.start;
        while offset < range.end {
            let count = usize::try_from(range.end - offset).unwrap_or(CHUNK).min(CHUNK);
            let page = tokio::select! {
                biased;
                () = revoked.cancelled() => Err(io::Error::from(io::ErrorKind::PermissionDenied)),
                result = file.read(offset, count) => result.map_err(io::Error::other),
            }?;
            if page.len() != count {
                Err(io::Error::from(io::ErrorKind::UnexpectedEof))?;
            }
            offset += count as u64;
            yield Frame::data(Bytes::from(page));
        }
    };
    StreamBody::new(stream).boxed_unsync()
}

pub(crate) async fn handle(
    state: &State,
    request: Request<Incoming>,
    connection: &Delivery,
) -> Result<Response<Body>> {
    let handler = state
        .streaming_download
        .as_ref()
        .ok_or(ApiError::Unavailable)?;
    if !matches!(*request.method(), Method::GET | Method::HEAD) || !request.body().is_end_stream() {
        return Err(ApiError::Invalid(
            "file request must be a bodyless GET or HEAD".into(),
        ));
    }
    let headers = request.headers();
    if one(headers, "sec-fetch-site")? != Some("same-origin") {
        return Err(ApiError::Unauthorized);
    }
    let mut device = state.access.application_device(headers, true, false)?;
    let mut selector = None;
    let mut pin = None;
    for (key, value) in
        url::form_urlencoded::parse(request.uri().query().unwrap_or_default().as_bytes())
    {
        match key.as_ref() {
            "device" if pin.is_none() => pin = Some(value),
            "file" if selector.is_none() => selector = Some(value),
            _ => return Err(ApiError::Invalid("invalid session file query".into())),
        }
    }
    if pin.as_deref() != Some(device.id.as_str()) {
        return Err(ApiError::Unauthorized);
    }
    let selector = selector.ok_or_else(|| ApiError::Invalid("missing file selector".into()))?;
    let permit = state
        .asset_deliveries
        .clone()
        .try_acquire_owned()
        .map_err(|_| ApiError::Capacity)?;
    connection.admit(ApiAdmission::new(Arc::new(permit)));
    let revoked = device.revoked.clone();
    device.id = state.browser_principal().await?;
    let file = tokio::select! {
        biased;
        () = revoked.cancelled() => return Err(ApiError::Unauthorized),
        file = handler.open(CallOrigin::Device(device), &selector) => file?,
    };
    let total = file.length();
    let etag = format!("\"{}\"", file.version());
    let mut response = Response::builder()
        .header(header::ETAG, &etag)
        .header(header::ACCEPT_RANGES, "bytes")
        .header(header::CONTENT_TYPE, file.mime())
        .header("cross-origin-resource-policy", "same-origin")
        .header(
            header::CONTENT_SECURITY_POLICY,
            "sandbox; default-src 'none'",
        );
    let range = if let Some(raw) = one(headers, "range")?
        && one(headers, "if-range")?.is_none_or(|expected| expected == etag)
    {
        let Some(span) = window(raw, total) else {
            return response
                .status(StatusCode::RANGE_NOT_SATISFIABLE)
                .header(header::CONTENT_RANGE, format!("bytes */{total}"))
                .header(header::CONTENT_LENGTH, 0)
                .body(full(Bytes::new()))
                .map_err(|_| ApiError::Unavailable);
        };
        response = response.status(StatusCode::PARTIAL_CONTENT).header(
            header::CONTENT_RANGE,
            format!("bytes {}-{}/{total}", span.start, span.end - 1),
        );
        span
    } else {
        0..total
    };
    let response = response.header(header::CONTENT_LENGTH, range.end - range.start);
    let body = if request.method() == Method::HEAD || range.is_empty() {
        full(Bytes::new())
    } else {
        body(file, range, revoked)
    };
    response.body(body).map_err(|_| ApiError::Unavailable)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn single_byte_window_handles_suffixes_bounds_and_empty_files() {
        assert_eq!(window("bytes=0-0", 10), Some(0..1));
        assert_eq!(window("bytes=2-55", 10), Some(2..10));
        assert_eq!(window("bytes=6-", 10), Some(6..10));
        assert_eq!(window("bytes=-3", 10), Some(7..10));
        assert_eq!(window("bytes=-99", 10), Some(0..10));
        assert_eq!(window("bytes=0-", 0), None);
        for raw in [
            "bytes=",
            "bytes=-0",
            "bytes=10-",
            "bytes=8-3",
            "bytes=0-3,6-7",
            "bytes=+1-",
            "lines=1-3",
        ] {
            assert_eq!(window(raw, 10), None, "{raw}");
        }
    }
}
