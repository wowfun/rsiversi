//! Explicit public-client authorization for a configured HTTP server.
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use bytes::Bytes;
use http_body_util::Full;
use hyper::{Method, Request, Response, header, server::conn::http1, service::service_fn};
use hyper_util::rt::TokioIo;
use rsi_credentials_protocol::SecretValue;
use rsi_mcp_protocol::OAuthClient;
use serde::Deserialize;
use sha2::{Digest as _, Sha256};
use std::{convert::Infallible, net::Ipv4Addr, sync::OnceLock, time::Duration};
use subtle::ConstantTimeEq as _;
use tokio::net::TcpListener;
use url::Url;

/// Authorization result without callback parameters, tokens or upstream diagnostics.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Failure {
    /// The authorization server declined the grant.
    Denied,
    /// No valid grant could be obtained.
    Unavailable,
}

#[derive(Deserialize)]
struct GrantResponse {
    token_type: String,
    access_token: String,
    expires_in: Option<u64>,
}

/// A one-time callback and its proof key. Dropping it closes the listener.
pub struct Authorization {
    listener: TcpListener,
    redirect: Url,
    state: String,
    verifier: String,
}

impl std::fmt::Debug for Authorization {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Authorization").finish_non_exhaustive()
    }
}

fn random() -> Result<String, Failure> {
    let mut bytes = [0; 32];
    getrandom::fill(&mut bytes).map_err(|_| Failure::Unavailable)?;
    Ok(URL_SAFE_NO_PAD.encode(bytes))
}

impl Authorization {
    /// Opens one loopback redirect for a validated server and returns the browser URL.
    pub async fn begin(
        server: &str,
        client: &OAuthClient,
        resource: &str,
    ) -> Result<(Self, String), Failure> {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
            .await
            .map_err(|_| Failure::Unavailable)?;
        let local = listener.local_addr().map_err(|_| Failure::Unavailable)?;
        let redirect = Url::parse(&format!("http://{local}/oauth/mcp-{server}"))
            .map_err(|_| Failure::Unavailable)?;
        let state = random()?;
        let verifier = random()?;
        let challenge = URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()));
        let mut url =
            Url::parse(&client.authorization_endpoint).map_err(|_| Failure::Unavailable)?;
        url.query_pairs_mut()
            .append_pair("response_type", "code")
            .append_pair("client_id", &client.client_id)
            .append_pair("redirect_uri", redirect.as_str())
            .append_pair("resource", resource)
            .append_pair("state", &state)
            .append_pair("code_challenge_method", "S256")
            .append_pair("code_challenge", &challenge);
        if let Some(scope) = &client.scope {
            url.query_pairs_mut().append_pair("scope", scope);
        }
        Ok((
            Self {
                listener,
                redirect,
                state,
                verifier,
            },
            url.into(),
        ))
    }

    fn callback<B>(&self, request: &Request<B>) -> Option<Result<String, Failure>> {
        if request.method() != Method::GET
            || request.uri().path() != self.redirect.path()
            || request.uri().authority().is_some()
            || request.headers().get(header::HOST)?.as_bytes()
                != self.redirect.authority().as_bytes()
        {
            return None;
        }
        let mut state = None;
        let mut code = None;
        let mut denied = false;
        for (name, value) in url::form_urlencoded::parse(request.uri().query()?.as_bytes()) {
            match name.as_ref() {
                "state" if state.is_none() => state = Some(value),
                "code" if code.is_none() && !value.is_empty() => code = Some(value),
                "error" if !denied => denied = true,
                "state" | "code" | "error" => return None,
                _ => {}
            }
        }
        if !bool::from(self.state.as_bytes().ct_eq(state?.as_bytes())) {
            return None;
        }
        match (code, denied) {
            (Some(value), false) => Some(Ok(value.into_owned())),
            (None, true) => Some(Err(Failure::Denied)),
            _ => None,
        }
    }

    async fn receive(&self) -> Result<String, Failure> {
        loop {
            let (socket, _) = self
                .listener
                .accept()
                .await
                .map_err(|_| Failure::Unavailable)?;
            let grant = OnceLock::new();
            let service = service_fn(|request| {
                let valid = self
                    .callback(&request)
                    .is_some_and(|result| grant.set(result).is_ok());
                let response = Response::builder()
                    .status(if valid {200}else{400})
                    .header(header::CACHE_CONTROL,"no-store")
                    .header(header::REFERRER_POLICY,"no-referrer")
                    .header(header::CONTENT_TYPE,"text/html; charset=utf-8")
                    .header(header::CONTENT_SECURITY_POLICY,"default-src 'none'; script-src 'unsafe-inline'; frame-ancestors 'none'")
                    .body(Full::new(Bytes::from_static(if valid {
                        b"<!doctype html><title>RSIversi</title><script>history.replaceState(null,'',location.pathname)</script>Return to RSIversi to check the connection. You can close this tab."
                    } else {
                        b"<!doctype html><title>RSIversi</title>Invalid authorization response."
                    }))).expect("static callback response");
                async { Ok::<_, Infallible>(response) }
            });
            let mut http = http1::Builder::new();
            http.keep_alive(false).max_buf_size(16 * 1024);
            let connection = http.serve_connection(TokioIo::new(socket), service);
            // An incomplete local request must not monopolize the callback.
            let _ = tokio::time::timeout(Duration::from_secs(3), connection).await;
            if let Some(result) = grant.into_inner() {
                return result;
            }
        }
    }

    /// Waits for the bound callback, closes the port and exchanges a single code.
    pub async fn exchange(
        self,
        client: &OAuthClient,
        resource: &str,
    ) -> Result<SecretValue, Failure> {
        let code = self.receive().await?;
        drop(self.listener);
        let http = reqwest::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(Duration::from_secs(30))
            .build()
            .map_err(|_| Failure::Unavailable)?;
        let mut response = http
            .post(&client.token_endpoint)
            .form(&[
                ("grant_type", "authorization_code"),
                ("code", &code),
                ("client_id", &client.client_id),
                ("redirect_uri", self.redirect.as_str()),
                ("code_verifier", &self.verifier),
                ("resource", resource),
            ])
            .send()
            .await
            .map_err(|_| Failure::Unavailable)?;
        if response.status() != reqwest::StatusCode::OK {
            return Err(Failure::Unavailable);
        }
        let mut buffer = Vec::new();
        while let Some(chunk) = response.chunk().await.map_err(|_| Failure::Unavailable)? {
            if buffer.len() + chunk.len() > 64 * 1024 {
                return Err(Failure::Unavailable);
            }
            buffer.extend_from_slice(&chunk);
        }
        let token: GrantResponse =
            serde_json::from_slice(&buffer).map_err(|_| Failure::Unavailable)?;
        if !token.token_type.eq_ignore_ascii_case("bearer")
            || token.expires_in == Some(0)
            || !token
                .access_token
                .bytes()
                .all(|byte| byte.is_ascii_graphic())
        {
            return Err(Failure::Unavailable);
        }
        SecretValue::new(token.access_token).map_err(|_| Failure::Unavailable)
    }
}
