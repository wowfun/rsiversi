use crate::{
    policy::{Policy, one},
    server::{Body, full},
};
use bytes::Bytes;
use http::{Request, Response};
use hyper::body::{Body as _, Incoming};
#[cfg(any(unix, windows))]
use rsi_api_protocol::LocalCompatibilityKey;
use rsi_api_protocol::{
    ApiError, AuthenticatedDevice, CallOrigin, DeviceAuthentication, DeviceId, Result,
};
use rsi_credentials_protocol::SecretValue;
use std::sync::Arc;
use tokio_util::sync::CancellationToken;

#[derive(Debug)]
pub(crate) enum Access {
    Remote {
        policy: Policy,
        authentication: Arc<dyn DeviceAuthentication>,
    },
    #[cfg(any(unix, windows))]
    Local(LocalCompatibilityKey),
}
#[derive(Clone)]
pub(crate) struct Caller {
    pub origin: CallOrigin,
    pub revoked: CancellationToken,
}
impl crate::server::State {
    pub(super) fn default_browser_principal(endpoint: &rsi_api_protocol::EndpointId) -> DeviceId {
        use sha2::{Digest, Sha256};
        rsi_counters::observe!(Hashing);
        let mut hash = Sha256::new();
        hash.update(b"rsi.http.browser-owner\0");
        hash.update(endpoint.as_str().as_bytes());
        let mut bytes = [0; 16];
        bytes.copy_from_slice(&hash.finalize()[..16]);
        DeviceId::from_bytes(bytes)
    }

    pub(super) async fn browser_principal(&self) -> Result<DeviceId> {
        if let Some(owner) = &self.browser_owner {
            owner.owner_id().await
        } else {
            Ok(self.fallback_browser_principal.clone())
        }
    }
}
impl Access {
    #[cfg_attr(
        not(any(unix, windows)),
        expect(
            clippy::unnecessary_wraps,
            reason = "Only Remote access exists without a native local transport"
        )
    )]
    fn remote(&self) -> Result<(&Policy, &Arc<dyn DeviceAuthentication>)> {
        match self {
            Self::Remote {
                policy,
                authentication,
            } => Ok((policy, authentication)),
            #[cfg(any(unix, windows))]
            Self::Local(_) => Err(ApiError::Unauthorized),
        }
    }
    pub fn fence(&self, request: &Request<Incoming>) -> Result<()> {
        let headers = request.headers();
        match self {
            Self::Remote { policy, .. } => {
                if one(headers, "x-rsi-local-key")?.is_some() {
                    return Err(ApiError::Unauthorized);
                }
                policy.fence(headers, request.uri(), request.version())
            }
            #[cfg(any(unix, windows))]
            Self::Local(key) => {
                if rsi_counters::observe!(Verification, request.version() != http::Version::HTTP_11)
                    || request.uri().authority().is_some()
                    || one(headers, "host")? != Some("rsi.local")
                    || one(headers, "x-rsi-local-key")? != Some(key.as_str())
                    || ["authorization", "cookie", "origin"]
                        .iter()
                        .any(|name| headers.contains_key(*name))
                {
                    return Err(ApiError::Unauthorized);
                }
                Ok(())
            }
        }
    }
    pub fn authenticate(&self, headers: &http::HeaderMap) -> Result<Caller> {
        rsi_counters::observe!(Verification);
        let caller = match self {
            Self::Remote { .. } => {
                let device = self.authenticate_device(headers)?;
                Caller {
                    revoked: device.revoked.clone(),
                    origin: CallOrigin::Device(device),
                }
            }
            #[cfg(any(unix, windows))]
            Self::Local(_) => Caller {
                origin: CallOrigin::Local,
                revoked: CancellationToken::new(),
            },
        };
        if let Some(expected) = expected_device(headers)?
            && !matches!(&caller.origin, CallOrigin::Device(device) if device.id == expected)
        {
            return Err(ApiError::Unauthorized);
        }
        Ok(caller)
    }

    /// Application documents use ordinary fetch, image and WebSocket requests.
    /// Browser-supplied Fetch Metadata and Origin fence their cookie authority;
    /// native API authentication keeps its independent CSRF and epoch rules.
    pub(super) fn application_device(
        &self,
        headers: &http::HeaderMap,
        safe_read: bool,
        websocket: bool,
    ) -> Result<AuthenticatedDevice> {
        let (policy, authentication) = self.remote()?;
        let site = one(headers, "sec-fetch-site")?;
        let direct_navigation = safe_read
            && site == Some("none")
            && one(headers, "sec-fetch-mode")? == Some("navigate")
            && one(headers, "sec-fetch-dest")? == Some("document");
        let socket_without_metadata = websocket && site.is_none();
        if (site != Some("same-origin") && !direct_navigation && !socket_without_metadata)
            || (!safe_read && one(headers, "origin")? != Some(policy.origin.as_str()))
            || one(headers, "authorization")?.is_some()
        {
            return Err(ApiError::Unauthorized);
        }
        let token = device_cookie(headers, policy)?.ok_or(ApiError::Unauthorized)?;
        let device = authenticate_token(authentication.as_ref(), token)?;
        if expected_device(headers)?.is_some_and(|expected| expected != device.id) {
            return Err(ApiError::Unauthorized);
        }
        Ok(device)
    }
    fn authenticate_device(&self, headers: &http::HeaderMap) -> Result<AuthenticatedDevice> {
        rsi_counters::observe!(Verification);
        let (policy, authentication) = self.remote()?;
        let bearer = one(headers, "authorization")?;
        let cookie = device_cookie(headers, policy)?;
        let token = match (bearer, cookie) {
            (Some(bearer), None) => bearer
                .strip_prefix("Bearer ")
                .ok_or(ApiError::Unauthorized)?,
            (None, Some(cookie)) => {
                policy.browser(headers)?;
                cookie
            }
            _ => return Err(ApiError::Unauthorized),
        };
        authenticate_token(authentication.as_ref(), token)
    }

    pub fn authenticate_socket(
        &self,
        headers: &http::HeaderMap,
        expected: &DeviceId,
    ) -> Result<Caller> {
        rsi_counters::observe!(Verification);
        let (policy, _) = self.remote()?;
        if policy.secure {
            return Err(ApiError::Unauthorized);
        }
        self.authenticate_mux_socket(headers, expected)
    }

    pub fn authenticate_mux_socket(
        &self,
        headers: &http::HeaderMap,
        expected: &DeviceId,
    ) -> Result<Caller> {
        rsi_counters::observe!(Verification);
        let (policy, authentication) = self.remote()?;
        if one(headers, "origin")? != Some(policy.origin.as_str())
            || one(headers, "authorization")?.is_some()
        {
            return Err(ApiError::Unauthorized);
        }
        let token = device_cookie(headers, policy)?.ok_or(ApiError::Unauthorized)?;
        let device = authenticate_token(authentication.as_ref(), token)?;
        if &device.id != expected {
            return Err(ApiError::Unauthorized);
        }
        Ok(Caller {
            revoked: device.revoked.clone(),
            origin: CallOrigin::Device(device),
        })
    }

    pub fn pairing(
        &self,
        headers: &http::HeaderMap,
        body: &Incoming,
        pairing: &rsi_api_device_api::PairingEndpoint,
    ) -> Result<Response<Body>> {
        use rsi_api_device_api::PairingReply;
        let (policy, authentication) = self.remote()?;
        policy.browser(headers)?;
        if body.size_hint().upper() != Some(0)
            || [
                "authorization",
                "x-rsi-launch-ticket",
                "x-rsi-expected-device",
            ]
            .iter()
            .any(|name| headers.contains_key(*name))
        {
            return Err(ApiError::Unauthorized);
        }
        device_cookie(headers, policy)?;
        let mut reply = pairing.exchange(
            one(headers, "x-rsi-pairing-action")?.ok_or(ApiError::Unauthorized)?,
            one(headers, "x-rsi-pairing-key")?.ok_or(ApiError::Unauthorized)?,
            one(headers, "x-rsi-pairing-code")?,
        )?;
        let mut response = Response::builder().header("content-type", "application/json");
        if let PairingReply::Completed { token } = &reply {
            match authentication.authenticate(token) {
                Ok(device) if !device.revoked.is_cancelled() => {
                    response = response.header(
                        "set-cookie",
                        device_cookie_value(token.expose_secret(), policy)?,
                    );
                }
                Ok(_) | Err(ApiError::Unauthorized) => reply = PairingReply::Revoked,
                Err(error) => return Err(error),
            }
        }
        rsi_counters::observe!(Serialization);
        let data = serde_json::to_vec(&reply)
            .map_err(|_| ApiError::Backend("pairing response encoding failed".into()))?;
        response
            .body(full(Bytes::from(data)))
            .map_err(|_| ApiError::Unavailable)
    }

    pub async fn bootstrap(
        &self,
        headers: &http::HeaderMap,
        body: &Incoming,
        bootstrap: &dyn crate::BrowserBootstrap,
        endpoint: &rsi_api_protocol::EndpointId,
        epoch: &rsi_api_protocol::HostEpoch,
        session_bootstrap: Option<&Arc<dyn crate::BrowserSessionBootstrap>>,
    ) -> Result<Response<Body>> {
        let (policy, authentication) = self.remote()?;
        policy.browser(headers)?;
        if body.size_hint().upper() != Some(0) || one(headers, "authorization")?.is_some() {
            return Err(ApiError::Unauthorized);
        }
        // Classify all credential headers before consuming one-use authority.
        let _cookie = device_cookie(headers, policy)?;
        let expected = expected_device(headers)?;
        let (device, token) = if let Some(ticket) = one(headers, "x-rsi-launch-ticket")? {
            if expected.is_some()
                || ticket.len() != 64
                || !ticket
                    .bytes()
                    .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
            {
                return Err(ApiError::Unauthorized);
            }
            let token = bootstrap.redeem(ticket)?;
            let device = authentication.authenticate(&token)?;
            if device.revoked.is_cancelled() {
                return Err(ApiError::Unauthorized);
            }
            (device, Some(token))
        } else {
            let device = self.authenticate_device(headers)?;
            if expected.is_some_and(|expected| expected != device.id) {
                return Err(ApiError::Unauthorized);
            }
            (device, None)
        };
        let extra = match session_bootstrap {
            Some(provider) => Some(provider.bootstrap_data().await),
            None => None,
        };
        let payload = bootstrap_json(endpoint, &device.id, epoch, extra.as_ref());
        rsi_counters::observe!(Serialization);
        let bytes = serde_json::to_vec(&payload)
            .map_err(|_| ApiError::Backend("bootstrap encoding failed".into()))?;
        let mut response = Response::new(full(Bytes::from(bytes)));
        response.headers_mut().insert(
            "content-type",
            http::HeaderValue::from_static("application/json"),
        );
        if let Some(token) = token {
            response.headers_mut().insert(
                "set-cookie",
                device_cookie_value(token.expose_secret(), policy)?,
            );
        }
        Ok(response)
    }

    pub async fn cookie(
        &self,
        path: &str,
        headers: &http::HeaderMap,
        body: &Incoming,
        endpoint: &rsi_api_protocol::EndpointId,
        epoch: &rsi_api_protocol::HostEpoch,
        session_bootstrap: Option<&Arc<dyn crate::BrowserSessionBootstrap>>,
    ) -> Result<Response<Body>> {
        let (policy, _) = self.remote().map_err(|_| ApiError::Unavailable)?;
        policy.browser(headers)?;
        if body.size_hint().upper() != Some(0) {
            return Err(ApiError::Invalid("cookie operations have no body".into()));
        }
        let expected = expected_device(headers)?;
        let login = path.ends_with("/login");
        let cookie_present = device_cookie(headers, policy)?.is_some();
        if !login && cookie_present && expected.is_none() {
            return Err(ApiError::Unauthorized);
        }
        let authenticated_device = if login
            || expected.is_some() && (cookie_present || headers.contains_key("authorization"))
        {
            let device = self.authenticate_device(headers)?;
            if expected.is_some_and(|expected| expected != device.id) {
                return Err(ApiError::Unauthorized);
            }
            Some(device)
        } else {
            None
        };
        let value = if login {
            let bearer = one(headers, "authorization")?
                .and_then(|value| value.strip_prefix("Bearer "))
                .ok_or(ApiError::Unauthorized)?;
            device_cookie_value(bearer, policy)?
        } else {
            format!(
                "{}=; Path=/; HttpOnly; SameSite=Strict; Max-Age=0{}",
                policy.cookie_name,
                if policy.secure { "; Secure" } else { "" }
            )
            .parse()
            .map_err(|_| ApiError::Unauthorized)?
        };
        let response_bytes = if login {
            let device = authenticated_device
                .as_ref()
                .ok_or(ApiError::Unauthorized)?;
            let extra = match session_bootstrap {
                Some(provider) => Some(provider.bootstrap_data().await),
                None => None,
            };
            let payload = bootstrap_json(endpoint, &device.id, epoch, extra.as_ref());
            rsi_counters::observe!(Serialization);
            let encoded = serde_json::to_vec(&payload)
                .map_err(|_| ApiError::Backend("login bootstrap encoding failed".into()))?;
            Bytes::from(encoded)
        } else {
            Bytes::from_static(b"{}")
        };
        let mut response = Response::new(full(response_bytes));
        response.headers_mut().insert(
            "content-type",
            http::HeaderValue::from_static("application/json"),
        );
        response.headers_mut().insert("set-cookie", value);
        Ok(response)
    }
}

#[derive(serde::Serialize)]
pub(crate) struct BootstrapPayload<'a> {
    endpoint_id: &'a rsi_api_protocol::EndpointId,
    device_id: &'a DeviceId,
    host_epoch: &'a rsi_api_protocol::HostEpoch,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub profile_preferences: Option<&'a serde_json::Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    boot_manifest: Option<&'a serde_json::Value>,
}

pub(crate) fn bootstrap_json<'a>(
    endpoint_id: &'a rsi_api_protocol::EndpointId,
    device_id: &'a DeviceId,
    host_epoch: &'a rsi_api_protocol::HostEpoch,
    extra: Option<&'a crate::BrowserBootstrapData>,
) -> BootstrapPayload<'a> {
    BootstrapPayload {
        endpoint_id,
        device_id,
        host_epoch,
        profile_preferences: extra.and_then(|data| data.profile_preferences.as_ref()),
        boot_manifest: extra.and_then(|data| data.boot_manifest.as_ref()),
    }
}

fn authenticate_token(
    authentication: &dyn DeviceAuthentication,
    token: &str,
) -> Result<AuthenticatedDevice> {
    rsi_counters::observe!(Verification);
    if token.len() != 64 {
        return Err(ApiError::Unauthorized);
    }
    let secret = SecretValue::new(token).map_err(|_| ApiError::Unauthorized)?;
    let device = authentication.authenticate(&secret)?;
    if device.revoked.is_cancelled() {
        return Err(ApiError::Unauthorized);
    }
    Ok(device)
}

fn expected_device(headers: &http::HeaderMap) -> Result<Option<DeviceId>> {
    one(headers, "x-rsi-expected-device")?
        .map(DeviceId::parse)
        .transpose()
}
fn device_cookie<'a>(
    headers: &'a http::HeaderMap,
    policy: &crate::policy::Policy,
) -> Result<Option<&'a str>> {
    let mut cookie = None;
    if let Some(cookies) = one(headers, "cookie")? {
        for part in cookies.split(';') {
            if let Some((key, value)) = part.trim().split_once('=')
                && key == policy.cookie_name
                && cookie.replace(value).is_some()
            {
                return Err(ApiError::Unauthorized);
            }
        }
    }
    Ok(cookie)
}

fn device_cookie_value(token: &str, policy: &crate::policy::Policy) -> Result<http::HeaderValue> {
    format!(
        "{}={token}; Path=/; HttpOnly; SameSite=Strict; Max-Age=2592000{}",
        policy.cookie_name,
        if policy.secure { "; Secure" } else { "" }
    )
    .parse()
    .map_err(|_| ApiError::Unauthorized)
}
