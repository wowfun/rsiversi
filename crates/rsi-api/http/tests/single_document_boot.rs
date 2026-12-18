use async_trait::async_trait;
use rsi_api::ApiRegistry;
use rsi_api_http::{
    AssetType, BrowserBootstrap, BrowserBootstrapData, BrowserSessionBootstrap, DocumentPolicy,
    HttpAsset, HttpAssets, HttpConfig, HttpServer, HttpServices,
};
use rsi_api_protocol::{
    ApiError, AuthenticatedDevice, ByteBudget, DeviceAuthentication, DeviceId, EndpointId,
    HostEpoch, Result,
};
use rsi_credentials_protocol::SecretValue;
use rsi_meta::Execution;
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use tokio::net::TcpListener;
use tokio_util::sync::CancellationToken;

const TOKEN_A: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const TOKEN_B: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
const TICKET_OK: &str = "1111111111111111111111111111111111111111111111111111111111111111";
const TICKET_EXPIRED: &str = "2222222222222222222222222222222222222222222222222222222222222222";

#[derive(Debug)]
struct FakeAuth {
    revoked_a: CancellationToken,
    revoked_b: CancellationToken,
}
impl DeviceAuthentication for FakeAuth {
    fn authenticate(&self, token: &SecretValue) -> Result<AuthenticatedDevice> {
        let (id, revoked) = match token.expose_secret() {
            TOKEN_A => (DeviceId::from_bytes([1; 16]), self.revoked_a.clone()),
            TOKEN_B => (DeviceId::from_bytes([2; 16]), self.revoked_b.clone()),
            _ => return Err(ApiError::Unauthorized),
        };
        if revoked.is_cancelled() {
            return Err(ApiError::Unauthorized);
        }
        Ok(AuthenticatedDevice { id, revoked })
    }
}

#[derive(Debug)]
struct FakeTickets {
    consumed: AtomicBool,
}
impl BrowserBootstrap for FakeTickets {
    fn redeem(&self, ticket: &str) -> Result<Arc<SecretValue>> {
        if ticket == TICKET_OK && !self.consumed.swap(true, Ordering::AcqRel) {
            return SecretValue::new(TOKEN_A)
                .map(Arc::new)
                .map_err(|_| ApiError::Unauthorized);
        }
        Err(ApiError::Unauthorized)
    }
}

#[derive(Debug)]
struct FakeAssets {
    budget: ByteBudget,
}
impl HttpAssets for FakeAssets {
    fn get(&self, path: &str) -> Result<Option<HttpAsset>> {
        if path == "/" || path == "/index.html" {
            let html = b"<!doctype html>\n<html lang=\"en\" data-rsi-manual-boot=\"1\"><head><title>RSI</title></head><body><div id=\"root\"></div></body></html>";
            return Ok(Some(HttpAsset {
                kind: AssetType::Html,
                policy: DocumentPolicy::default(),
                bytes: self.budget.copy(html)?,
            }));
        }
        Ok(None)
    }
}

#[derive(Debug)]
struct FakeSessionBootstrap;
#[async_trait]
impl BrowserSessionBootstrap for FakeSessionBootstrap {
    async fn bootstrap_data(&self) -> BrowserBootstrapData {
        BrowserBootstrapData {
            profile_preferences: Some(serde_json::json!({
                "scope_id": "a".repeat(32),
                "revision": 7,
                "value": {
                    "appearance": {
                        "theme": "dark",
                        "text_font_family": "O'Brien & <script>alert(1)</script>"
                    }
                }
            })),
            boot_manifest: Some(serde_json::json!({
                "revision": "c".repeat(64),
                "core_sha256": "d".repeat(64),
                "reload_required": false,
                "trusted_inline_styles": false,
                "desktop_bridge": { "name": "rsi.desktop.bridge", "version": 11 },
                "modules": []
            })),
        }
    }
}

async fn document(
    client: &reqwest::Client,
    origin: &str,
    cookie: Option<&str>,
    cache: &str,
) -> String {
    let mut request = client
        .get(format!("{origin}/"))
        .header("sec-fetch-site", "none")
        .header("sec-fetch-mode", "navigate")
        .header("sec-fetch-dest", "document");
    if let Some(cookie) = cookie {
        request = request.header("cookie", cookie);
    }
    let response = request.send().await.unwrap();
    assert_eq!(response.status(), 200);
    assert_eq!(response.headers()["cache-control"], cache);
    assert_eq!(response.headers()["vary"], "Cookie");
    let html = response.text().await.unwrap();
    assert!(!html.contains("data-rsi-preferences"));
    html
}

async fn check_login(
    request: reqwest::RequestBuilder,
    endpoint: &EndpointId,
    epoch: &HostEpoch,
    device: &DeviceId,
) -> (String, serde_json::Value) {
    let response = request.send().await.unwrap();
    assert_eq!(response.status(), 200);
    let header = response.headers()["set-cookie"].to_str().unwrap();
    assert!(header.contains("HttpOnly") && header.contains("SameSite=Strict"));
    let cookie = header.split_once(';').unwrap().0.to_owned();
    let data: serde_json::Value = serde_json::from_slice(&response.bytes().await.unwrap()).unwrap();
    assert_eq!(data["endpoint_id"], endpoint.as_str());
    assert_eq!(data["device_id"], device.as_str());
    assert_eq!(data["host_epoch"], epoch.as_str());
    assert_eq!(data["profile_preferences"]["revision"], 7);
    assert_eq!(
        data["boot_manifest"],
        FakeSessionBootstrap
            .bootstrap_data()
            .await
            .boot_manifest
            .unwrap()
    );
    (cookie, data)
}

fn assert_private_html(html: &str, data: &serde_json::Value) {
    assert!(html.contains("data-theme=\"dark\""));
    assert_eq!(html.matches("O'Brien").count(), 1);
    let embedded = html
        .split_once(r#"<script id="rsi-authenticated-bootstrap" type="application/json">"#)
        .unwrap()
        .1
        .split_once("</script>")
        .unwrap()
        .0;
    assert_eq!(
        &serde_json::from_str::<serde_json::Value>(embedded).unwrap(),
        data
    );
    assert!(html.contains(r"\u003c/script>"));
    assert!(!html.contains("</script>alert"));
}

#[tokio::test]
async fn single_document_boot_enforces_all_auth_modes_headers_escaping_and_cross_tab_logout_fence()
{
    let execution = Execution::native(tokio::runtime::Handle::current());
    let registry = Arc::new(ApiRegistry::new(execution.clone()));
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let origin = format!("http://{addr}");
    let auth = Arc::new(FakeAuth {
        revoked_a: CancellationToken::new(),
        revoked_b: CancellationToken::new(),
    });
    let endpoint = EndpointId::from_bytes([9; 16]);
    let epoch = HostEpoch::from_bytes([8; 16]);
    let mut server = HttpServer::from_listener(
        execution.clone(),
        listener,
        HttpConfig {
            bind: addr,
            public_origin: origin.clone(),
            tls: None,
            allow_loopback_http: true,
        },
        HttpServices {
            dispatch: registry.clone(),
            authentication: auth.clone(),
            endpoint: endpoint.clone(),
            epoch: epoch.clone(),
        },
    )
    .await
    .unwrap()
    .with_assets(Arc::new(FakeAssets {
        budget: ByteBudget::default(),
    }))
    .with_browser_bootstrap(Arc::new(FakeTickets {
        consumed: AtomicBool::new(false),
    }))
    .unwrap();
    server.set_browser_session_bootstrap(Some(Arc::new(FakeSessionBootstrap)));

    let stop = CancellationToken::new();
    let stop_task = stop.clone();
    let task = tokio::spawn(async move { server.serve(stop_task).await });
    let client = reqwest::Client::builder().no_proxy().build().unwrap();

    let post = |route: &str| {
        client
            .post(format!("{origin}/api/v2/{route}"))
            .header("origin", &origin)
            .header("x-rsi-csrf", "1")
    };
    let bootstrap = || post("browser-bootstrap");
    let public = document(&client, &origin, None, "no-store").await;
    assert!(!public.contains("rsi-authenticated-bootstrap"));
    assert!(!public.contains(epoch.as_str()));

    let a = DeviceId::from_bytes([1; 16]);
    let b = DeviceId::from_bytes([2; 16]);
    let (first, data) = check_login(
        bootstrap().header("x-rsi-launch-ticket", TICKET_OK),
        &endpoint,
        &epoch,
        &a,
    )
    .await;
    for ticket in [TICKET_OK, TICKET_EXPIRED] {
        let rejected = bootstrap()
            .header("cookie", &first)
            .header("x-rsi-launch-ticket", ticket)
            .send()
            .await
            .unwrap();
        assert_eq!(rejected.status(), 401);
    }
    let html = document(&client, &origin, Some(&first), "private, no-store").await;
    assert_private_html(&html, &data);

    let login = post("login")
        .header("x-rsi-expected-device", b.as_str())
        .bearer_auth(TOKEN_B);
    let (second, _) = check_login(login, &endpoint, &epoch, &b).await;
    // An older tab must never clear the replacement device's cookie.
    let stale = post("logout")
        .header("cookie", &second)
        .header("x-rsi-expected-device", a.as_str())
        .send()
        .await
        .unwrap();
    assert_eq!(stale.status(), 401);
    assert!(stale.headers().get("set-cookie").is_none());

    auth.revoked_b.cancel();
    let revoked = bootstrap().header("cookie", &second).send().await.unwrap();
    assert_eq!(revoked.status(), 401);
    assert_eq!(
        document(&client, &origin, Some(&second), "no-store").await,
        public
    );

    stop.cancel();
    task.await.unwrap().unwrap();
    registry.close().await;
}
