use futures_util::{StreamExt as _, future::BoxFuture};
use rsi_api::ApiRegistry;
use rsi_api_http::HttpAssetsContract;
use rsi_api_protocol::{
    ApiDispatch as _, ApiError, ApiOutput, ApiStream, AuthenticatedDevice, CallOrigin, DeviceId,
};
use rsi_meta::{ResolvedFactory, Runtime, UpdateMode};
use rsi_web_assets::{
    WebAssetControl, WebAssetControlContract, WebAssetsFactory, WebModuleGraph, WorkbenchSource,
};
use rsi_web_assets_api::{
    Commit, CommitModules, ModuleGraphOffer, Observe, ObserveModules, Offer, WebAssetsApi,
};
use sha2::{Digest as _, Sha256};
use std::{path::Path, sync::Arc, time::Duration};
use tokio_util::sync::CancellationToken;

const APPLICATION: &str = "0123456789abcdef0123456789abcdef";
fn bundle(root: &Path, version: u8) -> Vec<String> {
    std::fs::create_dir_all(root).unwrap();
    std::fs::write(root.join("index.html"), b"static").unwrap();
    let body = vec![version; 32];
    for name in ["renderer.js", "lazy.js"] {
        std::fs::write(root.join(name), &body).unwrap();
    }
    let digest = format!("{:x}", Sha256::digest(body));
    std::fs::write(
        root.join("ui-renderers.json"),
        serde_json::to_vec(&serde_json::json!({
            "format":1,"renderers":[{"id":"fixture.renderer","abi":1,"entry":"renderer.js",
            "files":[{"name":"renderer.js","sha256":digest},{"name":"lazy.js","sha256":digest}],
            "schemas":[{"name":"fixture.model","version":1}],"capabilities":[],"surfaces":["pane"]}]
        }))
        .unwrap(),
    )
    .unwrap();
    ["index.html", "renderer.js", "lazy.js", "ui-renderers.json"]
        .map(Into::into)
        .to_vec()
}
fn device(id: u8) -> CallOrigin {
    CallOrigin::Device(AuthenticatedDevice {
        id: DeviceId::from_bytes([id; 16]),
        revoked: CancellationToken::new(),
    })
}
struct Fixture {
    root: tempfile::TempDir,
    runtime: Runtime,
    registry: ApiRegistry,
    api: WebAssetsApi,
    assets: Arc<WebAssetControl>,
    graph: Arc<WebModuleGraph>,
}
impl Fixture {
    async fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        let files = bundle(&root.path().join("a"), b'a');
        let doc_dir = root.path().join("doc");
        std::fs::create_dir_all(&doc_dir).unwrap();
        std::fs::write(
            doc_dir.join("index.html"),
            b"<!doctype html><html><head></head><body>v1</body></html>",
        )
        .unwrap();
        let bridge = rsi_api_protocol::ProtocolDescriptor {
            name: "rsi.desktop.bridge".into(),
            version: 6,
        };
        let graph = Arc::new(WebModuleGraph::new(bridge).unwrap());
        graph
            .stage_workbench(WorkbenchSource::Directory(&doc_dir), None, &[], false)
            .unwrap()
            .publish(None)
            .unwrap();
        let runtime = Runtime::default();
        let plugin = runtime
            .root()
            .apply(
                ResolvedFactory::linked(
                    "assets",
                    "1",
                    UpdateMode::RestartRequired,
                    Arc::new(WebAssetsFactory),
                ),
                serde_json::json!({"directory":root.path().join("a"),"files":files}),
            )
            .await
            .unwrap();
        assert_eq!(plugin.snapshot().state, rsi_meta::FiberState::Active);
        let assets = runtime
            .root()
            .lookup_local::<WebAssetControlContract>()
            .unwrap();
        let registry = ApiRegistry::new(runtime.execution().clone());
        let api = WebAssetsApi::register(
            &registry,
            runtime.execution().clone(),
            assets.clone(),
            Some(graph.clone()),
        )
        .unwrap();
        Self {
            root,
            runtime,
            registry,
            api,
            assets,
            graph,
        }
    }
    fn call_spec(
        &self,
        index: usize,
        origin: CallOrigin,
        input: &impl serde::Serialize,
    ) -> BoxFuture<'static, rsi_api_protocol::Result<ApiOutput>> {
        let spec = &rsi_web_assets_api::operations()[index];
        let invocation = self.registry.admit(&spec.call(), origin).unwrap();
        let bytes = invocation
            .input_budget()
            .encode(input, spec.maximum_request_bytes)
            .unwrap();
        invocation.invoke(bytes)
    }
    fn call(
        &self,
        commit: bool,
        origin: CallOrigin,
        input: &impl serde::Serialize,
    ) -> BoxFuture<'static, rsi_api_protocol::Result<ApiOutput>> {
        self.call_spec(usize::from(commit), origin, input)
    }
    async fn observe(&self, origin: CallOrigin, application: &str) -> ApiStream {
        let ApiOutput::Stream(stream) = self
            .call(
                false,
                origin,
                &Observe {
                    application: application.into(),
                },
            )
            .await
            .unwrap()
        else {
            panic!()
        };
        stream
    }
    async fn publish(&self, version: u8) -> String {
        let path = self.root.path().join(format!("{version}"));
        let files = bundle(&path, version);
        let expected = self.assets.revision().unwrap();
        self.assets
            .stage(path, files)
            .unwrap()
            .wait()
            .await
            .unwrap()
            .publish(&expected)
            .unwrap()
    }
    fn exists(&self, revision: &str) -> bool {
        self.runtime
            .root()
            .lookup_local::<HttpAssetsContract>()
            .unwrap()
            .get(&format!("/rsi-renderers/{revision}/lazy.js"))
            .unwrap()
            .is_some()
    }
    async fn commit(
        &self,
        origin: CallOrigin,
        revision: &str,
        accept: bool,
    ) -> rsi_api_protocol::Result<ApiOutput> {
        self.call(
            true,
            origin,
            &Commit {
                application: APPLICATION.into(),
                revision: revision.into(),
                accept,
            },
        )
        .await
    }
    async fn close(self) {
        self.api.close().await;
        self.registry.close().await;
        assert!(self.runtime.shutdown().await.is_clean());
        assert_eq!(self.assets.retained_bytes(), 0);
    }
}
async fn next(stream: &mut ApiStream) -> Offer {
    let message = tokio::time::timeout(Duration::from_secs(3), stream.next())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    let offer: Offer = serde_json::from_slice(message.json.as_bytes()).unwrap();
    offer.validate().unwrap();
    offer
}
#[tokio::test]
async fn exact_commit_releases_old_lazy_imports_and_never_accepts_another_origin_or_duplicate() {
    let fixture = Fixture::new().await;
    let origin = device(1);
    let mut stream = fixture.observe(origin.clone(), APPLICATION).await;
    let a = next(&mut stream).await;
    fixture
        .commit(origin.clone(), &a.revision, true)
        .await
        .unwrap();
    let b = fixture.publish(b'b').await;
    let offer = next(&mut stream).await;
    assert_eq!(offer.revision, b);
    assert!(fixture.exists(&a.revision));
    assert!(fixture.exists(&b));
    assert!(fixture.commit(device(2), &b, true).await.is_err());
    assert!(
        fixture
            .commit(origin.clone(), &a.revision, true)
            .await
            .is_err()
    );
    assert!(fixture.exists(&a.revision));
    fixture.commit(origin.clone(), &b, true).await.unwrap();
    assert!(!fixture.exists(&a.revision));
    assert!(fixture.commit(origin, &b, true).await.is_err());
    drop(stream);
    fixture.close().await;
}
#[tokio::test]
async fn failed_mount_preserves_displayed_generation_until_observer_revocation() {
    let fixture = Fixture::new().await;
    let origin = device(3);
    let CallOrigin::Device(device) = &origin else {
        unreachable!()
    };
    let mut stream = fixture.observe(origin.clone(), APPLICATION).await;
    let a = next(&mut stream).await;
    fixture
        .commit(origin.clone(), &a.revision, true)
        .await
        .unwrap();
    fixture.publish(b'b').await;
    let b = next(&mut stream).await;
    fixture
        .commit(origin.clone(), &b.revision, false)
        .await
        .unwrap();
    assert!(fixture.exists(&a.revision));
    device.revoked.cancel();
    assert!(
        tokio::time::timeout(Duration::from_secs(2), stream.next())
            .await
            .unwrap()
            .is_none_or(|result| result.is_err())
    );
    assert!(!fixture.exists(&a.revision));
    drop(stream);
    fixture.close().await;
}
#[tokio::test]
async fn invalid_and_duplicate_observers_do_not_consume_ownership_and_all_slots_are_bounded() {
    let fixture = Fixture::new().await;
    assert!(
        fixture
            .call(
                false,
                device(1),
                &Observe {
                    application: "invalid".into()
                }
            )
            .await
            .is_err()
    );
    let mut first = fixture.observe(device(0), APPLICATION).await;
    next(&mut first).await;
    assert!(
        matches!(
            fixture
                .call(
                    false,
                    device(0),
                    &Observe {
                        application: APPLICATION.into()
                    }
                )
                .await,
            Err(ApiError::Capacity)
        ),
        "duplicate must fail while 15 permits remain"
    );
    let mut streams = vec![first];
    for index in 1..16 {
        let mut stream = fixture.observe(device(index), APPLICATION).await;
        next(&mut stream).await;
        streams.push(stream);
    }
    assert!(matches!(
        fixture
            .call(
                false,
                device(20),
                &Observe {
                    application: APPLICATION.into()
                }
            )
            .await,
        Err(ApiError::Capacity)
    ));
    drop(streams);
    fixture.close().await;
}
#[tokio::test]
async fn publications_coalesce_while_the_first_offer_is_waiting_for_dom_commit() {
    let fixture = Fixture::new().await;
    let origin = device(4);
    let mut stream = fixture.observe(origin.clone(), APPLICATION).await;
    let a = next(&mut stream).await;
    let b = fixture.publish(b'b').await;
    assert!(
        tokio::time::timeout(Duration::from_millis(30), stream.next())
            .await
            .is_err()
    );
    fixture.commit(origin, &a.revision, true).await.unwrap();
    assert_eq!(next(&mut stream).await.revision, b);
    drop(stream);
    fixture.close().await;
}

async fn next_module_offer(stream: &mut ApiStream) -> ModuleGraphOffer {
    let message = tokio::time::timeout(Duration::from_secs(3), stream.next())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    let offer: ModuleGraphOffer = serde_json::from_slice(message.json.as_bytes()).unwrap();
    offer.validate().unwrap();
    offer
}

#[tokio::test]
async fn module_graph_observation_pins_displayed_rolls_back_failed_mounts_and_reloads_stale_reconnects()
 {
    let fixture = Fixture::new().await;
    let origin = device(9);
    let gen1 = fixture.graph.current().unwrap();
    let rev1 = gen1.revision().to_owned();
    let core1 = gen1.core_sha256().to_owned();

    // 1. Connecting with `displayed_revision == current` pins `rev1` immediately without emitting a redundant offer.
    let ApiOutput::Stream(mut stream) = fixture
        .call_spec(
            2,
            origin.clone(),
            &ObserveModules {
                application: APPLICATION.into(),
                displayed_revision: Some(rev1.clone()),
                displayed_core_sha256: Some(core1.clone()),
            },
        )
        .await
        .unwrap()
    else {
        panic!("expected module stream");
    };
    assert!(
        tokio::time::timeout(Duration::from_millis(30), stream.next())
            .await
            .is_err(),
        "already-displayed current revision must not emit a redundant offer"
    );

    // 2. Publish Gen 2 with `trusted_inline_styles = true` -> changes `core_sha256`, so offer has `reload_required = true`;
    //    rejecting (`accept = false`) preserves `rev1` in `displayed`!
    let doc_dir = fixture.root.path().join("doc");
    let pub2 = fixture
        .graph
        .stage_workbench(WorkbenchSource::Directory(&doc_dir), None, &[], true)
        .unwrap()
        .publish(Some(&rev1))
        .unwrap();
    let offer2 = next_module_offer(&mut stream).await;
    assert_eq!(offer2.revision, pub2.revision);
    let document = fixture.graph.document_html().unwrap();
    let html = std::str::from_utf8(document.bytes.as_bytes()).unwrap();
    let (_, boot) = html
        .split_once(r#"<script id="rsi-web-boot" type="application/json">"#)
        .unwrap();
    let (json, _) = boot.split_once("</script>").unwrap();
    let embedded: rsi_web_assets::WebBootManifest = serde_json::from_str(json).unwrap();
    assert_eq!(embedded.desktop_bridge.version, 6);
    assert_eq!(embedded.desktop_bridge, offer2.manifest.desktop_bridge);
    assert!(offer2.reload_required);
    assert!(
        fixture.graph.has_retained_revision(&rev1),
        "displayed rev1 must stay leased in retiring while offer2 is pending"
    );
    fixture
        .call_spec(
            3,
            origin.clone(),
            &CommitModules {
                application: APPLICATION.into(),
                revision: offer2.revision.clone(),
                accept: false,
            },
        )
        .await
        .unwrap();
    assert!(
        fixture.graph.has_retained_revision(&rev1),
        "rejecting offer2 must retain rev1 as displayed"
    );

    // 3. Publish Gen 3 back to `trusted_inline_styles = false` + extra workbench CSS (`core3 != core1`) and accept;
    //    accepting releases `rev1`!
    std::fs::write(doc_dir.join("extra.css"), b"body{margin:0}").unwrap();
    let pub3 = fixture
        .graph
        .stage_workbench(WorkbenchSource::Directory(&doc_dir), None, &[], false)
        .unwrap()
        .publish(Some(&pub2.revision))
        .unwrap();
    let offer3 = next_module_offer(&mut stream).await;
    assert_eq!(offer3.revision, pub3.revision);
    assert!(offer3.reload_required);
    fixture
        .call_spec(
            3,
            origin.clone(),
            &CommitModules {
                application: APPLICATION.into(),
                revision: offer3.revision.clone(),
                accept: true,
            },
        )
        .await
        .unwrap();
    assert!(
        !fixture.graph.has_retained_revision(&rev1),
        "accepting offer3 must release retiring rev1 lease"
    );
    drop(stream);

    // 4. Reconnecting observer presenting now-unretained `rev1` immediately receives `reload_required: true`!
    let ApiOutput::Stream(mut stale_stream) = fixture
        .call_spec(
            2,
            device(10),
            &ObserveModules {
                application: APPLICATION.into(),
                displayed_revision: Some(rev1),
                displayed_core_sha256: Some(pub3.core_sha256),
            },
        )
        .await
        .unwrap()
    else {
        panic!("expected module stream");
    };
    let stale_offer = next_module_offer(&mut stale_stream).await;
    assert_eq!(stale_offer.revision, pub3.revision);
    assert!(
        stale_offer.reload_required,
        "reconnecting with unleased stale revision must immediately receive reload_required = true"
    );
    drop(stale_stream);

    // 5. Enforce 16-slot concurrent `observe-modules/1` cap per listener!
    let mut mod_streams = Vec::new();
    for idx in 0..16 {
        let ApiOutput::Stream(s) = fixture
            .call_spec(
                2,
                device(30 + idx),
                &ObserveModules {
                    application: APPLICATION.into(),
                    displayed_revision: None,
                    displayed_core_sha256: None,
                },
            )
            .await
            .unwrap()
        else {
            panic!()
        };
        mod_streams.push(s);
    }
    assert!(matches!(
        fixture
            .call_spec(
                2,
                device(99),
                &ObserveModules {
                    application: APPLICATION.into(),
                    displayed_revision: None,
                    displayed_core_sha256: None,
                },
            )
            .await,
        Err(ApiError::Capacity)
    ));
    drop(mod_streams);
    fixture.close().await;
}
