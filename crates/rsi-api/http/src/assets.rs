use crate::server::{Body, full};
use http::{HeaderMap, HeaderValue, Response};
use rsi_api_protocol::{ApiError, Result, RetainedBytes};
use rsi_meta::LocalContract;
use std::fmt;

/// Closed content types accepted for application assets.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AssetType {
    /// Application document.
    Html,
    /// External JavaScript module or Worker.
    JavaScript,
    /// External stylesheet.
    Css,
    /// WebAssembly module.
    Wasm,
    /// Application JSON data.
    Json,
    /// A plain-text asset, such as a bundled license.
    Text,
    /// Raster PNG asset.
    Png,
    /// Raster WebP asset.
    Webp,
    /// Raster JPEG asset.
    Jpeg,
    /// Raster GIF asset.
    Gif,
    /// Icon asset.
    Ico,
    /// Scalable SVG asset.
    Svg,
    /// Web Open Font Format.
    Woff,
    /// Web Open Font Format version two.
    Woff2,
    /// TrueType font.
    Ttf,
}
impl AssetType {
    /// Canonical media type shared by HTTP and native application delivery.
    pub fn mime(self) -> &'static str {
        match self {
            Self::Html => "text/html; charset=utf-8",
            Self::JavaScript => "text/javascript; charset=utf-8",
            Self::Css => "text/css; charset=utf-8",
            Self::Wasm => "application/wasm",
            Self::Json => "application/json",
            Self::Text => "text/plain; charset=utf-8",
            Self::Png => "image/png",
            Self::Webp => "image/webp",
            Self::Jpeg => "image/jpeg",
            Self::Gif => "image/gif",
            Self::Ico => "image/x-icon",
            Self::Svg => "image/svg+xml",
            Self::Woff => "font/woff",
            Self::Woff2 => "font/woff2",
            Self::Ttf => "font/ttf",
        }
    }
}

/// Closed immutable document policies; products supply framed asset paths or directory prefixes.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize)]
pub enum DocumentPolicy {
    /// Trusted application; scripts remain external and only named documents may be framed.
    Application {
        /// Root asset paths or single-segment directory prefixes ending in `/`; never URL or CSP text.
        frame_paths: Vec<String>,
        /// Allow remote HTTP(S) image sources in this application document.
        remote_images: bool,
        /// Allow user-initiated HTTP(S) subframes (such as right-dock Browser tabs).
        #[serde(default)]
        remote_frames: bool,
    },
    /// Explicit trusted extension document; permits inline styles, never inline scripts.
    TrustedExtensionApplication {
        /// The same bounded frame allowlist as Application.
        frame_paths: Vec<String>,
        /// Allow remote HTTP(S) image sources in this application document.
        remote_images: bool,
        /// Allow user-initiated HTTP(S) subframes (such as right-dock Browser tabs).
        #[serde(default)]
        remote_frames: bool,
    },
    /// Opaque script-enabled document with local data resources only.
    SandboxLocal,
    /// Opaque local file preview with disposable blob workers and no network access.
    SandboxLocalPreview,
    /// Opaque script-enabled document with explicit HTTPS resource access.
    SandboxHttps,
}
impl Default for DocumentPolicy {
    fn default() -> Self {
        Self::Application {
            frame_paths: Vec::new(),
            remote_images: false,
            remote_frames: false,
        }
    }
}
impl DocumentPolicy {
    /// Application requests retain their concrete Origin; opaque previews disclose no referrer.
    pub fn referrer_policy(&self) -> &'static str {
        match self {
            Self::Application { .. } | Self::TrustedExtensionApplication { .. } => "same-origin",
            Self::SandboxLocal | Self::SandboxLocalPreview | Self::SandboxHttps => "no-referrer",
        }
    }
    /// Builds a bounded response policy from an already selected immutable asset.
    pub fn content_security_policy(&self, origin: &str) -> Result<String> {
        let url = url::Url::parse(origin)
            .map_err(|_| ApiError::Invalid("invalid document origin".into()))?;
        if rsi_counters::observe!(Budgets, origin.len() > 2048)
            || url.host_str().is_none()
            || !url.username().is_empty()
            || url.password().is_some()
            || !matches!(url.path(), "" | "/")
            || url.query().is_some()
            || url.fragment().is_some()
            || origin
                .chars()
                .any(|c| c.is_whitespace() || matches!(c, '\'' | '"' | ';'))
        {
            return Err(ApiError::Invalid("invalid document origin".into()));
        }
        self.for_origin(origin, false)
    }

    fn for_origin(&self, origin: &str, webview: bool) -> Result<String> {
        match self {
            Self::Application {
                frame_paths,
                remote_images,
                remote_frames,
            }
            | Self::TrustedExtensionApplication {
                frame_paths,
                remote_images,
                remote_frames,
            } => {
                if rsi_counters::observe!(Budgets, frame_paths.len() > 32)
                    || frame_paths.iter().any(|path| {
                        let name = path
                            .strip_prefix('/')
                            .unwrap_or("")
                            .strip_suffix('/')
                            .unwrap_or_else(|| path.strip_prefix('/').unwrap_or(""));
                        !path.starts_with('/')
                            || name.is_empty()
                            || matches!(name, "." | "..")
                            || rsi_counters::observe!(Budgets, path.len() > 256)
                            || !name.bytes().all(|b| {
                                b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-')
                            })
                    })
                {
                    return Err(ApiError::Invalid("invalid framed asset paths".into()));
                }
                let remote_frames = *remote_frames && !webview;
                let frames = if frame_paths.is_empty() {
                    if remote_frames {
                        "http: https:".into()
                    } else {
                        "'none'".into()
                    }
                } else {
                    let mut list = frame_paths
                        .iter()
                        .map(|path| format!("{origin}{path}"))
                        .collect::<Vec<_>>()
                        .join(" ");
                    if remote_frames {
                        list.push_str(" http: https:");
                    }
                    list
                };
                let socket = origin
                    .strip_prefix("http://")
                    .map_or_else(String::new, |authority| format!(" ws://{authority}"));
                let ipc = match (webview, cfg!(windows)) {
                    (true, true) => " http://ipc.localhost",
                    (true, false) => " ipc://localhost",
                    (false, _) => "",
                };
                let images = if *remote_images { " http: https:" } else { "" };
                let styles = if matches!(self, Self::TrustedExtensionApplication { .. }) {
                    "style-src 'self'; style-src-elem 'self' 'unsafe-inline'; style-src-attr 'unsafe-inline'"
                } else {
                    "style-src 'self'"
                };
                Ok(format!(
                    "default-src 'none'; script-src 'self' 'wasm-unsafe-eval'; {styles}; connect-src 'self'{socket}{ipc}; worker-src 'self'; img-src 'self' blob:{images}; font-src 'self'; frame-src {frames}; base-uri 'none'; object-src 'none'; frame-ancestors 'none'; form-action 'none'"
                ))
            }
            Self::SandboxLocal | Self::SandboxLocalPreview | Self::SandboxHttps => {
                let workers = if matches!(self, Self::SandboxLocalPreview) {
                    "blob:"
                } else {
                    "'none'"
                };
                let https = if matches!(self, Self::SandboxHttps) {
                    " https:"
                } else {
                    ""
                };
                let connect = if matches!(self, Self::SandboxHttps) {
                    "https:"
                } else {
                    "'none'"
                };
                Ok(format!(
                    "sandbox allow-scripts; default-src 'none'; script-src 'unsafe-inline' blob:{https}; style-src 'unsafe-inline' blob:{https}; img-src data: blob:{https}; font-src blob: data:{https}; connect-src {connect}; worker-src {workers}; frame-src 'none'; base-uri 'none'; object-src 'none'; frame-ancestors {origin}; form-action 'none'"
                ))
            }
        }
    }
}

/// Listener-owned public origin and its most common static response policy.
#[derive(Debug)]
pub struct AssetOrigin {
    origin: String,
    static_csp: HeaderValue,
    webview: bool,
}

impl AssetOrigin {
    pub(crate) fn admitted(origin: String, webview: bool) -> Self {
        let static_csp = DocumentPolicy::default()
            .for_origin(&origin, webview)
            .expect("default asset policy has no frame paths")
            .parse()
            .expect("listener has a valid authority");
        Self {
            origin,
            static_csp,
            webview,
        }
    }

    /// The configured canonical scheme and authority.
    pub fn as_str(&self) -> &str {
        &self.origin
    }

    fn csp(&self, policy: &DocumentPolicy) -> Result<HeaderValue> {
        if *policy == DocumentPolicy::default() {
            return Ok(self.static_csp.clone());
        }
        policy
            .for_origin(self.as_str(), self.webview)?
            .parse()
            .map_err(|_| ApiError::Invalid("invalid document policy".into()))
    }
}

/// Immutable application bytes with their owning retention lease.
#[derive(Clone, Debug)]
pub struct HttpAsset {
    /// Registered representation; never inferred from an untrusted request.
    pub kind: AssetType,
    /// Response policy selected by the immutable asset provider.
    pub policy: DocumentPolicy,
    /// Provider-admitted immutable bytes shared through transport delivery.
    pub bytes: RetainedBytes,
}

/// Read-only exact bundle lookup; providers own input validation and retirement.
#[async_trait::async_trait]
pub trait HttpAssets: fmt::Debug + Send + Sync + 'static {
    /// Returns one exact absolute URI path, or None for a missing asset.
    async fn get(&self, path: &str) -> Result<Option<HttpAsset>>;
}

/// Nominal Local capability for explicitly composed application assets.
#[derive(Debug)]
pub struct HttpAssetsContract;
impl LocalContract for HttpAssetsContract {
    const KEY: &'static str = "rsi.api.http.assets";
    type Service = dyn HttpAssets;
}

/// Builds a standard asset HTTP response with CSP, `Referrer-Policy`, `X-Content-Type-Options: nosniff`,
/// and range/encoding rejection.
#[allow(clippy::missing_panics_doc)]
pub fn response(
    asset: Option<HttpAsset>,
    headers: &HeaderMap,
    origin: &AssetOrigin,
) -> Result<Response<Body>> {
    if headers.contains_key("range") {
        return Err(ApiError::Invalid(
            "asset requests do not accept byte ranges".into(),
        ));
    }
    let Some(asset) = asset else {
        return Ok(Response::builder()
            .status(404)
            .body(full(bytes::Bytes::new()))
            .expect("constant response"));
    };
    respond(asset.kind, &asset.policy, origin, asset.bytes.into_bytes())
}

pub(crate) fn respond(
    kind: AssetType,
    policy: &DocumentPolicy,
    origin: &AssetOrigin,
    bytes: bytes::Bytes,
) -> Result<Response<Body>> {
    Ok(Response::builder()
        .status(200)
        .header("content-type", kind.mime())
        .header("content-length", bytes.len())
        .header("content-security-policy", origin.csp(policy)?)
        .header("referrer-policy", policy.referrer_policy())
        .header("x-content-type-options", "nosniff")
        .body(full(bytes))
        .expect("constant asset headers"))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn static_policy_is_shared_per_origin_without_replacing_document_rules() {
        let origin = AssetOrigin::admitted("http://127.0.0.1:8787".into(), false);
        let a = origin.csp(&DocumentPolicy::default()).unwrap();
        let b = origin.csp(&DocumentPolicy::default()).unwrap();
        assert_eq!(a.as_bytes().as_ptr(), b.as_bytes().as_ptr());
        assert!(a.to_str().unwrap().contains("ws://127.0.0.1:8787"));
        let preview = origin.csp(&DocumentPolicy::SandboxLocalPreview).unwrap();
        assert_ne!(a, preview);
        assert!(
            preview
                .to_str()
                .unwrap()
                .contains("frame-ancestors http://127.0.0.1:8787")
        );
    }

    #[test]
    fn only_embedded_applications_can_connect_to_local_ipc_and_cannot_frame_remote_pages() {
        let webview = AssetOrigin::admitted("http://127.0.0.1:8787".into(), true);
        let app = DocumentPolicy::TrustedExtensionApplication {
            frame_paths: vec!["/preview-local.html".into()],
            remote_images: false,
            remote_frames: true,
        };
        let embedded = webview.csp(&app).unwrap();
        let policy = embedded.to_str().unwrap();
        assert!(policy.contains(if cfg!(windows) {
            " http://ipc.localhost;"
        } else {
            " ipc://localhost;"
        }));
        assert!(policy.contains("frame-src http://127.0.0.1:8787/preview-local.html;"));
        let browser = app.content_security_policy(webview.as_str()).unwrap();
        assert!(!browser.contains("ipc"));
        assert!(browser.contains("/preview-local.html http: https:;"));
        for sandbox in [
            DocumentPolicy::SandboxLocal,
            DocumentPolicy::SandboxLocalPreview,
            DocumentPolicy::SandboxHttps,
        ] {
            assert!(
                !webview
                    .csp(&sandbox)
                    .unwrap()
                    .to_str()
                    .unwrap()
                    .contains("ipc")
            );
        }
    }

    #[test]
    fn trusted_extension_styles_do_not_relax_scripts_or_the_default_policy() {
        let policy = DocumentPolicy::TrustedExtensionApplication {
            frame_paths: vec![],
            remote_images: false,
            remote_frames: false,
        }
        .content_security_policy("http://127.0.0.1:8787")
        .unwrap();
        assert!(policy.contains("style-src-elem 'self' 'unsafe-inline'"));
        assert!(policy.contains("style-src-attr 'unsafe-inline'"));
        assert!(policy.contains("script-src 'self' 'wasm-unsafe-eval';"));
        assert!(policy.contains("img-src 'self' blob:; font-src 'self'; frame-src 'none'"));
        assert!(
            !DocumentPolicy::default()
                .content_security_policy("http://127.0.0.1:8787")
                .unwrap()
                .contains("unsafe-inline")
        );
    }
    #[test]
    fn remote_frames_appends_only_http_and_https_to_frame_src() {
        let policy = DocumentPolicy::Application {
            frame_paths: vec!["/preview-local.html".into()],
            remote_images: true,
            remote_frames: true,
        }
        .content_security_policy("http://127.0.0.1:8787")
        .unwrap();
        assert!(
            policy.contains("frame-src http://127.0.0.1:8787/preview-local.html http: https:;")
        );
        assert!(!policy.contains("file:"));
        assert!(!policy.contains("data:"));
        assert!(!policy.contains("javascript:"));
        let only_remote = DocumentPolicy::Application {
            frame_paths: vec![],
            remote_images: false,
            remote_frames: true,
        }
        .content_security_policy("https://localhost")
        .unwrap();
        assert!(only_remote.contains("frame-src http: https:;"));
    }
    #[test]
    fn document_origins_and_frame_paths_cannot_inject_directives() {
        assert!(
            DocumentPolicy::Application {
                frame_paths: vec![],
                remote_images: false,
                remote_frames: false,
            }
            .content_security_policy("http://127.0.0.1:8787")
            .unwrap()
            .contains("connect-src 'self' ws://127.0.0.1:8787;")
        );
        for origin in ["https://localhost:8443", "rsi://localhost"] {
            let policy = DocumentPolicy::Application {
                frame_paths: vec!["/preview-local.html".into(), "/downloads/".into()],
                remote_images: false,
                remote_frames: false,
            };
            assert!(
                policy
                    .content_security_policy(origin)
                    .unwrap()
                    .contains(&format!("frame-src {origin}/preview-local.html"))
            );
            assert!(
                policy
                    .content_security_policy(origin)
                    .unwrap()
                    .contains(&format!("{origin}/downloads/"))
            );
            assert_eq!(policy.referrer_policy(), "same-origin");
            let local = DocumentPolicy::SandboxLocal
                .content_security_policy(origin)
                .unwrap();
            assert!(local.contains("sandbox allow-scripts;"));
            assert!(local.contains("img-src data: blob:;"));
            assert!(local.contains("connect-src 'none';"));
            assert!(local.contains("worker-src 'none';"));
            let preview = DocumentPolicy::SandboxLocalPreview
                .content_security_policy(origin)
                .unwrap();
            assert_eq!(
                preview,
                local.replace("worker-src 'none';", "worker-src blob:;")
            );
            assert!(local.contains("frame-src 'none';"));
            assert!(local.contains("base-uri 'none';"));
            assert!(local.contains("object-src 'none';"));
            assert!(local.contains("form-action 'none'"));
            assert!(!local.contains("allow-same-origin"));
        }
        for origin in [
            "https://user:secret@localhost",
            "https://localhost/path",
            "https://localhost;script-src *",
            "https://localhost/?x=1",
        ] {
            assert!(
                DocumentPolicy::default()
                    .content_security_policy(origin)
                    .is_err()
            );
        }
        for path in [
            "/",
            "/../",
            "/./",
            "//foreign",
            "/../x",
            "/x;script-src *",
            "/x?query",
        ] {
            assert!(
                DocumentPolicy::Application {
                    frame_paths: vec![path.into()],
                    remote_images: false,
                    remote_frames: false,
                }
                .content_security_policy("https://localhost")
                .is_err()
            );
        }
    }
}
