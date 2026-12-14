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
    fn redeem(&self, ticket: &SecretValue) -> Result<SecretValue> {
        if ticket.expose_secret() == TICKET_OK
            && !self.consumed.swap(true, Ordering::AcqRel)
        {
            return SecretValue::new(TOKEN_A).map_err(|_| ApiError::Unauthorized);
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

#[tokio::test]
async fn single_document_boot_enforces_all_auth_modes_headers_escaping_and_cross_tab_logout_fence() {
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

    // 1. Unauthenticated GET / returns public shell with no-store, Vary: Cookie, and zero private state.
    let unauth = client
        .get(format!("{origin}/"))
        .header("sec-fetch-site", "none")
        .header("sec-fetch-mode", "navigate")
        .header("sec-fetch-dest", "document")
        .send()
        .await
        .unwrap();
    assert_eq!(unauth.status(), 200);
    assert_eq!(unauth.headers().get("cache-control").unwrap(), "no-store");
    assert_eq!(unauth.headers().get("vary").unwrap(), "Cookie");
    let unauth_body = unauth.text().await.unwrap();
    assert!(!unauth_body.contains("rsi-authenticated-bootstrap"));
    assert!(!unauth_body.contains("data-rsi-preferences"));
    assert!(!unauth_body.contains(epoch.as_str()));

    // 2. First one-use ticket exchange sets HttpOnly cookie and returns enriched bootstrap payload.
    let ticket_res = client
        .post(format!("{origin}/api/v2/browser-bootstrap"))
        .header("origin", &origin)
        .header("x-rsi-csrf", "1")
        .header("x-rsi-launch-ticket", TICKET_OK)
        .send()
        .await
        .unwrap();
    assert_eq!(ticket_res.status(), 200);
    let set_cookie_a = ticket_res
        .headers()
        .get("set-cookie")
        .unwrap()
        .to_str()
        .unwrap()
        .to_owned();
    assert!(set_cookie_a.contains("HttpOnly") && set_cookie_a.contains("SameSite=Strict"));
    let cookie_a = set_cookie_a.split(';').next().unwrap().to_owned();
    let ticket_json: serde_json::Value =
        serde_json::from_slice(&ticket_res.bytes().await.unwrap()).unwrap();
    assert_eq!(ticket_json["endpoint_id"], endpoint.as_str());
    assert_eq!(
        ticket_json["device_id"],
        DeviceId::from_bytes([1; 16]).as_str()
    );
    assert_eq!(ticket_json["host_epoch"], epoch.as_str());
    assert_eq!(ticket_json["profile_preferences"]["revision"], 7);
    let manifest = FakeSessionBootstrap
        .bootstrap_data()
        .await
        .boot_manifest
        .unwrap();
    assert_eq!(ticket_json["boot_manifest"], manifest);

    // 3. Consumed ticket and expired ticket both return 401 even when a valid cookie is sent.
    for bad_ticket in [TICKET_OK, TICKET_EXPIRED] {
        let rejected = client
            .post(format!("{origin}/api/v2/browser-bootstrap"))
            .header("origin", &origin)
            .header("x-rsi-csrf", "1")
            .header("cookie", &cookie_a)
            .header("x-rsi-launch-ticket", bad_ticket)
            .send()
            .await
            .unwrap();
        assert_eq!(rejected.status(), 401);
    }

    // 4. Authenticated GET / returns private, no-store, Vary: Cookie, data-theme, and escaped bootstrap script.
    let auth_doc = client
        .get(format!("{origin}/"))
        .header("cookie", &cookie_a)
        .header("sec-fetch-site", "none")
        .header("sec-fetch-mode", "navigate")
        .header("sec-fetch-dest", "document")
        .send()
        .await
        .unwrap();
    assert_eq!(auth_doc.status(), 200);
    assert_eq!(
        auth_doc.headers().get("cache-control").unwrap(),
        "private, no-store"
    );
    assert_eq!(auth_doc.headers().get("vary").unwrap(), "Cookie");
    let auth_html = auth_doc.text().await.unwrap();
    assert!(auth_html.contains("data-theme=\"dark\""));
    assert!(!auth_html.contains("data-rsi-preferences"));
    assert_eq!(auth_html.matches("O'Brien").count(), 1);
    let embedded = auth_html
        .split_once(r#"id="rsi-authenticated-bootstrap" type="application/json">"#)
        .unwrap()
        .1
        .split_once("</script>")
        .unwrap()
        .0;
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(embedded).unwrap(),
        ticket_json
    );
    assert!(
        auth_html.contains(r#"<script id="rsi-authenticated-bootstrap" type="application/json">"#)
    );
    assert!(auth_html.contains(r"\u003c/script>"));
    assert!(!auth_html.contains("</script>alert"));

    // 5. Device receipt login (Tab A switches to Device B) returns enriched bootstrap JSON + new cookie.
    let login_res = client
        .post(format!("{origin}/api/v2/login"))
        .header("origin", &origin)
        .header("x-rsi-csrf", "1")
        .header("x-rsi-expected-device", DeviceId::from_bytes([2; 16]).as_str())
        .bearer_auth(TOKEN_B)
        .send()
        .await
        .unwrap();
    assert_eq!(login_res.status(), 200);
    let cookie_b = login_res
        .headers()
        .get("set-cookie")
        .unwrap()
        .to_str()
        .unwrap()
        .split(';')
        .next()
        .unwrap()
        .to_owned();
    let login_json: serde_json::Value =
        serde_json::from_slice(&login_res.bytes().await.unwrap()).unwrap();
    assert_eq!(
        login_json["device_id"],
        DeviceId::from_bytes([2; 16]).as_str()
    );
    assert_eq!(login_json["host_epoch"], epoch.as_str());
    assert_eq!(login_json["boot_manifest"], manifest);

    // 6. Cross-tab logout fence: stale Tab B (Device A) cannot clear Tab A's Device B cookie.
    let stale_logout = client
        .post(format!("{origin}/api/v2/logout"))
        .header("origin", &origin)
        .header("x-rsi-csrf", "1")
        .header("cookie", &cookie_b)
        .header("x-rsi-expected-device", DeviceId::from_bytes([1; 16]).as_str())
        .send()
        .await
        .unwrap();
    assert_eq!(stale_logout.status(), 401);
    assert!(stale_logout.headers().get("set-cookie").is_none());

    // 7. Revoked device gets 401 on bootstrap and falls back to public unauthenticated shell on GET /.
    auth.revoked_b.cancel();
    let revoked_boot = client
        .post(format!("{origin}/api/v2/browser-bootstrap"))
        .header("origin", &origin)
        .header("x-rsi-csrf", "1")
        .header("cookie", &cookie_b)
        .send()
        .await
        .unwrap();
    assert_eq!(revoked_boot.status(), 401);

    let revoked_root = client
        .get(format!("{origin}/"))
        .header("cookie", &cookie_b)
        .header("sec-fetch-site", "none")
        .header("sec-fetch-mode", "navigate")
        .header("sec-fetch-dest", "document")
        .send()
        .await
        .unwrap();
    assert_eq!(revoked_root.status(), 200);
    assert_eq!(revoked_root.headers().get("cache-control").unwrap(), "no-store");
    let revoked_html = revoked_root.text().await.unwrap();
    assert!(!revoked_html.contains("rsi-authenticated-bootstrap"));

    stop.cancel();
    task.await.unwrap().unwrap();
    registry.close().await;
}
