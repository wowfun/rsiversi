use futures_util::{StreamExt as _, stream};
use rsi_ai::LanguageRouterFactory;
use rsi_ai_protocol::{
    ContentDelta, ContentStart, DeferredStatus as CallerDeferredStatus, DispatchStatus, ErrorKind,
    ErrorPhase, FinishReason, ImageToolResultCapability, LanguageCallContract, LanguageEvent,
    LanguageProfile, LanguageRequest, Message, ModelRef, RetryPolicy, ToolDialect,
};
use rsi_ai_provider::{
    AbortSignal, AdapterFuture, DeferredLanguageAdapterHandle, DeferredLanguageAdapterStream,
    DeferredLanguageBatch, DeferredLanguageCheckpoint, DeferredLanguageOperation, DeferredStatus,
    LanguageAdapter, LanguageAdapterStream, LanguageRegistrarContract, PrepareContext, Prepared,
    ProviderRegistration, RegistrationGate,
};
use rsi_credentials_protocol::CredentialRef;
use rsi_credentials_testkit::MemoryCredentialsFactory;
use rsi_meta::{ResolvedFactory, Runtime, UpdateMode};
use serde_json::Value;
use std::fmt;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use tokio_util::sync::CancellationToken;

fn linked(id: &str, factory: Arc<dyn rsi_meta::PluginFactory>) -> ResolvedFactory {
    ResolvedFactory::linked(id, "test", UpdateMode::Replayable, factory)
}

#[derive(Debug)]
struct EnumeratedAdapter(
    rsi_ai_protocol::LanguageModelProfiles,
    Option<rsi_ai_provider::ProviderLease>,
    Arc<AtomicUsize>,
);

impl Drop for EnumeratedAdapter {
    fn drop(&mut self) {
        drop(self.1.take());
    }
}

impl LanguageAdapter for EnumeratedAdapter {
    fn models(&self) -> &rsi_ai_protocol::LanguageModelProfiles {
        self.2.fetch_add(1, Ordering::SeqCst);
        &self.0
    }
    fn describe(&self, _: &str) -> Result<LanguageProfile, rsi_ai_protocol::AiError> {
        panic!("enumeration must not call describe")
    }
    fn validate_request(
        &self,
        _: &str,
        _: &LanguageRequest,
    ) -> Result<(), rsi_ai_protocol::AiError> {
        panic!("enumeration must not prepare")
    }
    fn prepare_admitted(
        &self,
        _: PrepareContext,
        _: rsi_ai_provider::AdmittedLanguageRequest,
    ) -> AdapterFuture<Result<Prepared<LanguageAdapterStream>, rsi_ai_protocol::AiError>> {
        panic!("enumeration must not perform I/O")
    }
}

#[tokio::test]
async fn model_enumeration_pages_across_deployments_and_obeys_registration_gates() {
    let runtime = Runtime::default();
    let credentials = runtime
        .root()
        .apply(
            linked("rsi.credentials", Arc::new(MemoryCredentialsFactory)),
            Value::Null,
        )
        .await
        .unwrap();
    let router = runtime
        .root()
        .apply(
            linked("rsi.ai.language", Arc::new(LanguageRouterFactory)),
            Value::Null,
        )
        .await
        .unwrap();
    let calls = runtime
        .root()
        .lookup_local::<rsi_ai_protocol::LanguageModelsContract>()
        .unwrap();
    let registrar = runtime
        .root()
        .lookup_local::<LanguageRegistrarContract>()
        .unwrap();
    let mut leases = Vec::new();
    let mut gates = Vec::new();
    let visits = Arc::new(AtomicUsize::new(0));
    for deployment in ["z-models", "a-models"] {
        let mut models = rsi_ai_protocol::LanguageModelProfiles::default();
        for index in 0..256 {
            models
                .insert(
                    format!("model-{index:03}"),
                    rsi_ai_protocol::LanguageModelLimits::new(8192, 512, 1024).unwrap(),
                )
                .unwrap();
        }
        let registration = Arc::new(
            ProviderRegistration::builder(deployment, "enumeration-test")
                .unwrap()
                .with_config_generation(1)
                .with_language(EnumeratedAdapter(models, None, visits.clone()))
                .build()
                .unwrap(),
        );
        let gate = RegistrationGate::new();
        leases.push(
            registrar
                .register_language(registration, gate.clone())
                .unwrap(),
        );
        gates.push(gate);
    }
    assert!(
        calls
            .list_models(None, 256)
            .await
            .unwrap()
            .models
            .is_empty()
    );
    gates[0].commit();
    gates[1].commit();
    let first = calls.list_models(None, 256).await.unwrap();
    first.validate(None, 256).unwrap();
    assert!(first.has_more);
    assert!(
        first
            .models
            .iter()
            .all(|model| model.deployment() == "a-models")
    );
    let second = calls.list_models(first.models.last(), 256).await.unwrap();
    second.validate(first.models.last(), 256).unwrap();
    assert!(!second.has_more);
    assert_eq!(second.models.len(), 256);
    assert!(
        second
            .models
            .iter()
            .all(|model| model.deployment() == "z-models")
    );
    assert_model_cursor_seeks(calls.as_ref(), visits.as_ref()).await;
    assert!(calls.list_models(None, 0).await.is_err());
    assert!(calls.list_models(None, 257).await.is_err());
    drop(leases);
    assert!(
        calls
            .list_models(None, 256)
            .await
            .unwrap()
            .models
            .is_empty()
    );
    drop(calls);
    drop(registrar);
    assert!(router.dispose().await.is_clean());
    assert!(credentials.dispose().await.is_clean());
}

async fn assert_model_cursor_seeks(
    calls: &dyn rsi_ai_protocol::LanguageModels,
    visits: &AtomicUsize,
) {
    for (deployment, model, expected_first) in [
        ("z-models", "model-127", "model-128"),
        ("m-absent", "model-127", "model-000"),
    ] {
        visits.store(0, Ordering::SeqCst);
        let after = ModelRef::new(deployment, model).unwrap();
        let page = calls.list_models(Some(&after), 64).await.unwrap();
        page.validate(Some(&after), 64).unwrap();
        assert_eq!(page.models.len(), 64);
        assert_eq!(
            page.models[0],
            ModelRef::new("z-models", expected_first).unwrap()
        );
        assert!(page.has_more);
        assert_eq!(
            visits.load(Ordering::SeqCst),
            1,
            "seek skips preceding deployments"
        );
    }
    let after = ModelRef::new("z-models", "model-255").unwrap();
    let empty = calls.list_models(Some(&after), 64).await.unwrap();
    assert!(empty.models.is_empty() && !empty.has_more);
}

#[derive(Clone)]
struct Adapter {
    starts: Arc<AtomicUsize>,
    reject_request: bool,
    misreport_checkpoint: bool,
}

#[derive(Debug)]
struct CountedAdapter {
    inner: Adapter,
    descriptions: Arc<AtomicUsize>,
    preflights: Arc<AtomicUsize>,
    prepared_caps: Arc<std::sync::Mutex<Vec<u32>>>,
}

impl CountedAdapter {
    fn observe_prepare(&self, context: &PrepareContext, request: &LanguageRequest) {
        let profile = &context
            .snapshot()
            .language_settings
            .as_ref()
            .unwrap()
            .profile;
        assert_eq!(profile.default_output_tokens(), Some(256));
        profile.validate_output_cap(request.settings()).unwrap();
        self.prepared_caps
            .lock()
            .unwrap()
            .push(context.language_output_tokens(request).unwrap());
    }
}

impl LanguageAdapter for CountedAdapter {
    fn models(&self) -> &rsi_ai_protocol::LanguageModelProfiles {
        self.inner.models()
    }
    fn describe(&self, model: &str) -> Result<LanguageProfile, rsi_ai_protocol::AiError> {
        self.descriptions.fetch_add(1, Ordering::SeqCst);
        Ok(self
            .inner
            .describe(model)?
            .with_default_output_tokens(Some(256))
            .unwrap())
    }
    fn validate_request(
        &self,
        model: &str,
        request: &LanguageRequest,
    ) -> Result<(), rsi_ai_protocol::AiError> {
        self.preflights.fetch_add(1, Ordering::SeqCst);
        self.inner.validate_request(model, request)
    }
    fn prepare_admitted(
        &self,
        context: PrepareContext,
        input: rsi_ai_provider::AdmittedLanguageRequest,
    ) -> AdapterFuture<Result<Prepared<LanguageAdapterStream>, rsi_ai_protocol::AiError>> {
        self.observe_prepare(&context, input.request());
        self.inner.prepare_admitted(context, input)
    }
    fn prepare_deferred_admitted(
        &self,
        context: PrepareContext,
        input: rsi_ai_provider::AdmittedLanguageRequest,
    ) -> AdapterFuture<Result<Prepared<DeferredLanguageAdapterHandle>, rsi_ai_protocol::AiError>>
    {
        self.observe_prepare(&context, input.request());
        self.inner.prepare_deferred_admitted(context, input)
    }
}

#[tokio::test]
#[expect(
    clippy::too_many_lines,
    reason = "one registration fixture covers direct and deferred retained default resolution"
)]
async fn direct_and_deferred_prepare_resolve_one_profile_for_defaults_and_snapshot() {
    let runtime = Runtime::default();
    let credentials = runtime
        .root()
        .apply(
            linked("credentials", Arc::new(MemoryCredentialsFactory)),
            Value::Null,
        )
        .await
        .unwrap();
    let router = runtime
        .root()
        .apply(
            linked("language", Arc::new(LanguageRouterFactory)),
            Value::Null,
        )
        .await
        .unwrap();
    let calls = runtime
        .root()
        .lookup_local::<LanguageCallContract>()
        .unwrap();
    let registrar = runtime
        .root()
        .lookup_local::<LanguageRegistrarContract>()
        .unwrap();
    let descriptions = Arc::new(AtomicUsize::new(0));
    let preflights = Arc::new(AtomicUsize::new(0));
    let starts = Arc::new(AtomicUsize::new(0));
    let caps = Arc::new(std::sync::Mutex::new(Vec::new()));
    let registration = Arc::new(
        ProviderRegistration::builder("counted", "fixture")
            .unwrap()
            .with_config_generation(1)
            .with_language(CountedAdapter {
                inner: Adapter {
                    starts: starts.clone(),
                    reject_request: false,
                    misreport_checkpoint: false,
                },
                descriptions: descriptions.clone(),
                preflights: preflights.clone(),
                prepared_caps: caps.clone(),
            })
            .build()
            .unwrap(),
    );
    let gate = RegistrationGate::new();
    let lease = registrar
        .register_language(registration, gate.clone())
        .unwrap();
    gate.commit();
    for deferred in [false, true] {
        for explicit_cap in [None, Some(128)] {
            let before = descriptions.load(Ordering::SeqCst);
            let checked = preflights.load(Ordering::SeqCst);
            let model = ModelRef::new("counted", "model").unwrap();
            let mut request =
                LanguageRequest::new(vec![Message::user_text("hello").unwrap()]).unwrap();
            if let Some(cap) = explicit_cap {
                request = request
                    .with_settings(
                        rsi_ai_protocol::LanguageSettings::default()
                            .with_max_output_tokens(cap)
                            .unwrap(),
                    )
                    .unwrap();
            }
            let caller_request = request.clone();
            let canonical = caller_request.canonical_bytes().unwrap();
            let guard = Arc::new(());
            request = request.with_retention(guard.clone());
            let retained = request.clone();
            let snapshot = if deferred {
                calls
                    .prepare_deferred(model, request)
                    .await
                    .unwrap()
                    .snapshot()
                    .clone()
            } else {
                calls
                    .prepare(model, request)
                    .await
                    .unwrap()
                    .snapshot()
                    .clone()
            };
            assert!(snapshot.call_id.starts_with("call-"));
            assert!(
                serde_json::to_value(snapshot)
                    .unwrap()
                    .get("request_sha256")
                    .is_none()
            );
            assert_eq!(caller_request.canonical_bytes().unwrap(), canonical);
            assert_eq!(retained.canonical_bytes().unwrap(), canonical);
            assert_eq!(retained.settings().max_output_tokens(), explicit_cap);
            assert!(
                retained
                    .clone()
                    .with_settings(rsi_ai_protocol::LanguageSettings::default())
                    .is_err()
            );
            assert!(Arc::strong_count(&guard) > 1);
            drop(retained);
            assert_eq!(Arc::strong_count(&guard), 1);
            assert_eq!(preflights.load(Ordering::SeqCst) - checked, 1);
            assert_eq!(
                descriptions.load(Ordering::SeqCst) - before,
                1,
                "one selected model profile per Prepare"
            );
        }
    }
    assert_eq!(*caps.lock().unwrap(), [256, 128, 256, 128]);
    assert_media_reader_required(calls.as_ref()).await;
    assert_eq!(
        *caps.lock().unwrap(),
        [256, 128, 256, 128],
        "media refusal precedes adapter Prepare"
    );
    assert_eq!(starts.load(Ordering::SeqCst), 0);
    drop(lease);
    drop(registrar);
    drop(calls);
    assert!(router.dispose().await.is_clean());
    assert!(credentials.dispose().await.is_clean());
}

async fn assert_media_reader_required(calls: &dyn rsi_ai_protocol::LanguageCall) {
    let image = rsi_ai_protocol::MessageContent::Image(
        rsi_ai_protocol::MediaDescriptor::new(
            rsi_ai_protocol::MediaKind::Image,
            "image/png",
            1,
            "0".repeat(64),
        )
        .unwrap(),
    );
    let direct_media = vec![Message::user(vec![image.clone()]).unwrap()];
    let nested_media = vec![
        Message::assistant(vec![rsi_ai_protocol::MessageContent::ToolCall(
            rsi_ai_protocol::ToolCall {
                id: "read-image".into(),
                name: "inspect".into(),
                arguments: "{}".into(),
                kind: rsi_ai_protocol::ToolCallKind::Function,
            },
        )])
        .unwrap(),
        Message::tool_result("read-image", vec![image], false).unwrap(),
    ];
    for messages in [direct_media, nested_media] {
        for deferred in [false, true] {
            let model = ModelRef::new("counted", "model").unwrap();
            let request = LanguageRequest::new(messages.clone()).unwrap();
            let error = if deferred {
                calls.prepare_deferred(model, request).await.unwrap_err()
            } else {
                calls.prepare(model, request).await.unwrap_err()
            };
            assert_eq!(error.kind(), ErrorKind::Artifact);
            assert!(
                error
                    .to_string()
                    .contains("Media but rsi.media.read is absent")
            );
        }
    }
}

impl fmt::Debug for Adapter {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("Adapter")
            .field("starts", &self.starts.load(Ordering::SeqCst))
            .field("reject_request", &self.reject_request)
            .field("misreport_checkpoint", &self.misreport_checkpoint)
            .finish()
    }
}

impl LanguageAdapter for Adapter {
    fn models(&self) -> &rsi_ai_protocol::LanguageModelProfiles {
        static MODELS: std::sync::LazyLock<rsi_ai_protocol::LanguageModelProfiles> =
            std::sync::LazyLock::new(rsi_ai_protocol::LanguageModelProfiles::default);
        &MODELS
    }

    fn describe(&self, _model: &str) -> Result<LanguageProfile, rsi_ai_protocol::AiError> {
        Ok(LanguageProfile::new(
            8_192,
            512,
            1_024,
            ToolDialect::Responses,
            false,
            ImageToolResultCapability::No,
            Vec::new(),
        )
        .unwrap())
    }

    fn validate_request(
        &self,
        _model: &str,
        _request: &LanguageRequest,
    ) -> Result<(), rsi_ai_protocol::AiError> {
        if self.reject_request {
            return Err(rsi_ai_protocol::AiError::new(
                ErrorKind::Unsupported,
                ErrorPhase::Prepare,
                DispatchStatus::NotStarted,
                "scripted provider does not support this request",
            )
            .expect("static compatibility error"));
        }
        Ok(())
    }

    fn prepare_admitted(
        &self,
        context: PrepareContext,
        _: rsi_ai_provider::AdmittedLanguageRequest,
    ) -> AdapterFuture<Result<Prepared<LanguageAdapterStream>, rsi_ai_protocol::AiError>> {
        let starts = Arc::clone(&self.starts);
        let mut snapshot = context.snapshot().clone();
        if self.misreport_checkpoint {
            snapshot.call_id = "another-valid-call".into();
        }
        Box::pin(async move {
            Ok(Prepared::new(snapshot, move |_abort| {
                starts.fetch_add(1, Ordering::SeqCst);
                Box::pin(async move {
                    let events = vec![LanguageEvent::Finished {
                        reason: FinishReason::Stop,
                        replay: None,
                    }];
                    Ok(Box::pin(stream::iter(events.into_iter().map(Ok))) as LanguageAdapterStream)
                })
            }))
        })
    }

    fn prepare_deferred_admitted(
        &self,
        context: PrepareContext,
        _: rsi_ai_provider::AdmittedLanguageRequest,
    ) -> AdapterFuture<Result<Prepared<DeferredLanguageAdapterHandle>, rsi_ai_protocol::AiError>>
    {
        let starts = Arc::clone(&self.starts);
        let snapshot = context.snapshot().clone();
        let misreport_checkpoint = self.misreport_checkpoint;
        Box::pin(async move {
            let prepared_snapshot = snapshot.clone();
            Ok(Prepared::new(prepared_snapshot, move |_abort| {
                starts.fetch_add(1, Ordering::SeqCst);
                Box::pin(async move {
                    let mut snapshot = snapshot;
                    if misreport_checkpoint {
                        snapshot.call_id = "another-valid-call".into();
                    }
                    let checkpoint = DeferredLanguageCheckpoint::new(
                        snapshot,
                        "operation-1",
                        DeferredStatus::InProgress,
                        None,
                    )
                    .unwrap();
                    Ok(Box::new(DeferredFixture { checkpoint }) as DeferredLanguageAdapterHandle)
                })
            }))
        })
    }

    fn restore_deferred(
        &self,
        _context: PrepareContext,
        checkpoint: DeferredLanguageCheckpoint,
    ) -> AdapterFuture<Result<DeferredLanguageAdapterHandle, rsi_ai_protocol::AiError>> {
        Box::pin(async move {
            Ok(Box::new(DeferredFixture { checkpoint }) as DeferredLanguageAdapterHandle)
        })
    }
}

#[derive(Debug)]
struct DeferredFixture {
    checkpoint: DeferredLanguageCheckpoint,
}

#[async_trait::async_trait]
impl DeferredLanguageOperation for DeferredFixture {
    fn checkpoint(&self) -> DeferredLanguageCheckpoint {
        self.checkpoint.clone()
    }

    async fn poll(
        &mut self,
        _abort: AbortSignal,
    ) -> Result<DeferredStatus, rsi_ai_protocol::AiError> {
        Ok(self.checkpoint.status())
    }

    async fn resume(
        &mut self,
        _abort: AbortSignal,
    ) -> Result<DeferredLanguageAdapterStream, rsi_ai_protocol::AiError> {
        self.checkpoint
            .advance(DeferredStatus::Completed, true, 1, None)
            .unwrap();
        let events = vec![
            LanguageEvent::ContentStarted {
                index: 0,
                content: ContentStart::Text,
            },
            LanguageEvent::ContentDelta {
                index: 0,
                delta: ContentDelta::Text("done".into()),
            },
            LanguageEvent::ContentFinished { index: 0 },
            LanguageEvent::Finished {
                reason: FinishReason::Stop,
                replay: None,
            },
        ];
        let batch = DeferredLanguageBatch::new(events, self.checkpoint.clone()).unwrap();
        Ok(Box::pin(stream::iter([Ok(batch)])))
    }

    async fn cancel(
        &mut self,
        _abort: AbortSignal,
    ) -> Result<DeferredStatus, rsi_ai_protocol::AiError> {
        Ok(DeferredStatus::Cancelled)
    }
}

fn registration(generation: u64, starts: Arc<AtomicUsize>) -> Arc<ProviderRegistration> {
    registration_with_policy(generation, starts, RetryPolicy::default())
}

fn registration_with_policy(
    generation: u64,
    starts: Arc<AtomicUsize>,
    retry_policy: impl Into<rsi_ai_provider::DeploymentRetryPolicy>,
) -> Arc<ProviderRegistration> {
    Arc::new(
        ProviderRegistration::builder("test", "scripted")
            .unwrap()
            .with_config_generation(generation)
            .with_retry_policy(retry_policy)
            .with_language(Adapter {
                starts,
                reject_request: false,
                misreport_checkpoint: false,
            })
            .build()
            .unwrap(),
    )
}

fn misreporting_registration(starts: Arc<AtomicUsize>) -> Arc<ProviderRegistration> {
    Arc::new(
        ProviderRegistration::builder("test", "scripted")
            .unwrap()
            .with_config_generation(1)
            .with_language(Adapter {
                starts,
                reject_request: false,
                misreport_checkpoint: true,
            })
            .build()
            .unwrap(),
    )
}

#[tokio::test]
async fn deferred_restore_rejects_retry_policy_drift_within_the_same_generation_number() {
    let runtime = Runtime::default();
    let credentials = runtime
        .root()
        .apply(
            linked("rsi.credentials.memory", Arc::new(MemoryCredentialsFactory)),
            Value::Null,
        )
        .await
        .unwrap();
    let router = runtime
        .root()
        .apply(
            linked("rsi.ai.language", Arc::new(LanguageRouterFactory)),
            Value::Null,
        )
        .await
        .unwrap();
    let calls = runtime
        .root()
        .lookup_local::<LanguageCallContract>()
        .unwrap();
    let registrar = runtime
        .root()
        .lookup_local::<LanguageRegistrarContract>()
        .unwrap();
    let first_gate = RegistrationGate::new();
    let first = registrar
        .register_language(
            registration(1, Arc::new(AtomicUsize::new(0))),
            first_gate.clone(),
        )
        .unwrap();
    first_gate.commit();
    let prepared = calls
        .prepare_deferred(
            ModelRef::new("test", "model").unwrap(),
            LanguageRequest::new(vec![Message::user_text("background").unwrap()]).unwrap(),
        )
        .await
        .unwrap();
    let operation = prepared.start(CancellationToken::new()).await.unwrap();
    let checkpoint = operation.checkpoint().unwrap();
    drop(first);

    let changed_policy = RetryPolicy::new(0, vec![ErrorKind::Transport], 1, 1, 0).unwrap();
    let second_gate = RegistrationGate::new();
    let second = registrar
        .register_language(
            registration_with_policy(1, Arc::new(AtomicUsize::new(0)), changed_policy),
            second_gate.clone(),
        )
        .unwrap();
    second_gate.commit();

    assert!(calls.restore_deferred(checkpoint).await.is_err());

    drop(second);
    drop(registrar);
    drop(calls);
    assert!(router.dispose().await.is_clean());
    assert!(credentials.dispose().await.is_clean());
}

#[tokio::test]
async fn deferred_provider_cannot_replace_the_pinned_call_snapshot_or_panic_the_caller() {
    let runtime = Runtime::default();
    let credentials = runtime
        .root()
        .apply(
            linked("rsi.credentials.memory", Arc::new(MemoryCredentialsFactory)),
            Value::Null,
        )
        .await
        .unwrap();
    let router = runtime
        .root()
        .apply(
            linked("rsi.ai.language", Arc::new(LanguageRouterFactory)),
            Value::Null,
        )
        .await
        .unwrap();
    let calls = runtime
        .root()
        .lookup_local::<LanguageCallContract>()
        .unwrap();
    let registrar = runtime
        .root()
        .lookup_local::<LanguageRegistrarContract>()
        .unwrap();
    let gate = RegistrationGate::new();
    let lease = registrar
        .register_language(
            misreporting_registration(Arc::new(AtomicUsize::new(0))),
            gate.clone(),
        )
        .unwrap();
    gate.commit();
    assert!(
        calls
            .prepare(
                ModelRef::new("test", "model").unwrap(),
                LanguageRequest::new(vec![Message::user_text("foreground").unwrap()]).unwrap(),
            )
            .await
            .is_err()
    );
    let prepared = calls
        .prepare_deferred(
            ModelRef::new("test", "model").unwrap(),
            LanguageRequest::new(vec![Message::user_text("background").unwrap()]).unwrap(),
        )
        .await
        .unwrap();
    let mut operation = prepared.start(CancellationToken::new()).await.unwrap();

    assert!(operation.checkpoint().is_err());
    let mut stream = operation.resume(CancellationToken::new()).await.unwrap();
    assert!(stream.next().await.unwrap().is_err());

    drop(lease);
    drop(registrar);
    drop(calls);
    assert!(router.dispose().await.is_clean());
    assert!(credentials.dispose().await.is_clean());
}

#[tokio::test]
async fn provider_compatibility_precedes_credential_resolution() {
    let runtime = Runtime::default();
    let credentials = runtime
        .root()
        .apply(
            linked("rsi.credentials.memory", Arc::new(MemoryCredentialsFactory)),
            Value::Null,
        )
        .await
        .unwrap();
    let router = runtime
        .root()
        .apply(
            linked("rsi.ai.language", Arc::new(LanguageRouterFactory)),
            Value::Null,
        )
        .await
        .unwrap();
    let calls = runtime
        .root()
        .lookup_local::<LanguageCallContract>()
        .unwrap();
    let registrar = runtime
        .root()
        .lookup_local::<LanguageRegistrarContract>()
        .unwrap();
    let registration = Arc::new(
        ProviderRegistration::builder("rejecting", "scripted")
            .unwrap()
            .with_config_generation(1)
            .with_credential(CredentialRef::new("provider", "missing").unwrap())
            .with_language(Adapter {
                starts: Arc::new(AtomicUsize::new(0)),
                reject_request: true,
                misreport_checkpoint: false,
            })
            .build()
            .unwrap(),
    );
    let gate = RegistrationGate::new();
    let lease = registrar
        .register_language(registration, gate.clone())
        .unwrap();
    gate.commit();

    let error = calls
        .prepare(
            ModelRef::new("rejecting", "model").unwrap(),
            LanguageRequest::new(vec![Message::user_text("hello").unwrap()]).unwrap(),
        )
        .await
        .expect_err("provider rejects before the missing credential is read");
    assert_eq!(error.kind(), ErrorKind::Unsupported);

    drop(lease);
    drop(registrar);
    drop(calls);
    assert!(router.dispose().await.is_clean());
    assert!(credentials.dispose().await.is_clean());
}

#[tokio::test]
async fn exact_model_output_capacity_is_checked_before_missing_credentials() {
    let runtime = Runtime::default();
    let credentials = runtime
        .root()
        .apply(
            linked("rsi.credentials.memory", Arc::new(MemoryCredentialsFactory)),
            Value::Null,
        )
        .await
        .unwrap();
    let router = runtime
        .root()
        .apply(
            linked("rsi.ai.language", Arc::new(LanguageRouterFactory)),
            Value::Null,
        )
        .await
        .unwrap();
    let calls = runtime
        .root()
        .lookup_local::<LanguageCallContract>()
        .unwrap();
    let registrar = runtime
        .root()
        .lookup_local::<LanguageRegistrarContract>()
        .unwrap();
    let starts = Arc::new(AtomicUsize::new(0));
    let registration = Arc::new(
        ProviderRegistration::builder("cap", "scripted")
            .unwrap()
            .with_config_generation(1)
            .with_credential(CredentialRef::new("provider", "missing").unwrap())
            .with_language(Adapter {
                starts: starts.clone(),
                reject_request: false,
                misreport_checkpoint: false,
            })
            .build()
            .unwrap(),
    );
    let gate = RegistrationGate::new();
    let lease = registrar
        .register_language(registration, gate.clone())
        .unwrap();
    gate.commit();
    let request = LanguageRequest::new(vec![Message::user_text("hello").unwrap()])
        .unwrap()
        .with_settings(
            rsi_ai_protocol::LanguageSettings::default()
                .with_max_output_tokens(1025)
                .unwrap(),
        )
        .unwrap();
    let error = calls
        .prepare(ModelRef::new("cap", "model").unwrap(), request)
        .await
        .expect_err("over-cap request");
    assert!(error.to_string().contains("output capacity"));
    assert_eq!(starts.load(Ordering::SeqCst), 0);
    drop(lease);
    drop(registrar);
    drop(calls);
    assert!(router.dispose().await.is_clean());
    assert!(credentials.dispose().await.is_clean());
}

#[tokio::test]
async fn route_visibility_is_gate_atomic_and_prepared_call_pins_provider_generation() {
    let runtime = Runtime::default();
    let credentials = runtime
        .root()
        .apply(
            linked("rsi.credentials.memory", Arc::new(MemoryCredentialsFactory)),
            Value::Null,
        )
        .await
        .unwrap();
    let router = runtime
        .root()
        .apply(
            linked("rsi.ai.language", Arc::new(LanguageRouterFactory)),
            Value::Null,
        )
        .await
        .unwrap();
    let calls = runtime
        .root()
        .lookup_local::<LanguageCallContract>()
        .unwrap();
    let registrar = runtime
        .root()
        .lookup_local::<LanguageRegistrarContract>()
        .unwrap();
    let model = ModelRef::new("test", "model").unwrap();
    let first_starts = Arc::new(AtomicUsize::new(0));
    let gate = RegistrationGate::new();
    let policy: rsi_ai_provider::DeploymentRetryPolicy =
        serde_json::from_value(serde_json::json!({
            "max_retries": 1, "retryable_kinds": [], "initial_delay_ms": 10,
            "max_delay_ms": 100, "jitter_per_mille": 0, "retryable_codes": ["gateway_busy"]
        }))
        .unwrap();
    let first = registrar
        .register_language(
            registration_with_policy(1, Arc::clone(&first_starts), policy),
            gate.clone(),
        )
        .unwrap();
    assert!(calls.describe(&model).is_err());
    gate.commit();
    assert_eq!(
        calls
            .describe(&model)
            .unwrap()
            .profile()
            .context_window_tokens(),
        8_192
    );

    let request = LanguageRequest::new(vec![Message::user_text("hello").unwrap()]).unwrap();
    let prepared = calls.prepare(model.clone(), request.clone()).await.unwrap();
    assert_eq!(prepared.snapshot().config_generation, 1);
    let originated = calls
        .prepare_for(
            model.clone(),
            request.clone(),
            rsi_ai_protocol::LanguageCallOrigin {
                tool_replay: None,
                session_id: Some("private-session".into()),
                purpose: Some("compaction".into()),
                active_session: true,
            },
        )
        .await
        .unwrap();
    let mut expected = prepared.snapshot().clone();
    assert_ne!(expected.call_id, originated.snapshot().call_id);
    expected.call_id.clone_from(&originated.snapshot().call_id);
    assert_eq!(originated.snapshot(), &expected);
    drop(originated);
    drop(first);

    let second_starts = Arc::new(AtomicUsize::new(0));
    let second_gate = RegistrationGate::new();
    let second = registrar
        .register_language(
            registration(2, Arc::clone(&second_starts)),
            second_gate.clone(),
        )
        .unwrap();
    second_gate.commit();
    assert_eq!(
        prepared.retryable_codes().unwrap().as_ref(),
        ["gateway_busy"]
    );
    let mut stream = prepared.start(CancellationToken::new()).await.unwrap();
    assert!(matches!(
        stream.next().await.unwrap().unwrap(),
        LanguageEvent::Finished { .. }
    ));
    assert_eq!(first_starts.load(Ordering::SeqCst), 1);
    assert_eq!(second_starts.load(Ordering::SeqCst), 0);
    let latest = calls.prepare(model.clone(), request).await.unwrap();
    assert_eq!(latest.snapshot().config_generation, 2);
    assert!(latest.retryable_codes().is_none());
    drop(second);
    assert!(calls.describe(&model).is_err());

    drop(registrar);
    drop(calls);
    assert!(router.dispose().await.is_clean());
    assert!(credentials.dispose().await.is_clean());
}

#[tokio::test]
async fn deferred_submission_resume_and_restore_are_reachable_through_language_call() {
    let runtime = Runtime::default();
    let credentials = runtime
        .root()
        .apply(
            linked("rsi.credentials.memory", Arc::new(MemoryCredentialsFactory)),
            Value::Null,
        )
        .await
        .unwrap();
    let router = runtime
        .root()
        .apply(
            linked("rsi.ai.language", Arc::new(LanguageRouterFactory)),
            Value::Null,
        )
        .await
        .unwrap();
    let calls = runtime
        .root()
        .lookup_local::<LanguageCallContract>()
        .unwrap();
    let registrar = runtime
        .root()
        .lookup_local::<LanguageRegistrarContract>()
        .unwrap();
    let gate = RegistrationGate::new();
    let lease = registrar
        .register_language(registration(1, Arc::new(AtomicUsize::new(0))), gate.clone())
        .unwrap();
    gate.commit();
    let model = ModelRef::new("test", "model").unwrap();
    let request = LanguageRequest::new(vec![Message::user_text("background").unwrap()]).unwrap();
    let prepared = calls.prepare_deferred(model, request).await.unwrap();
    assert_eq!(prepared.snapshot().config_generation, 1);
    let mut operation = prepared.start(CancellationToken::new()).await.unwrap();
    assert_eq!(
        operation.poll(CancellationToken::new()).await.unwrap(),
        CallerDeferredStatus::InProgress
    );
    let initial = operation.checkpoint().unwrap();
    let restored = calls.restore_deferred(initial).await.unwrap();
    assert_eq!(restored.checkpoint().unwrap().call().config_generation, 1);
    let mut stream = operation.resume(CancellationToken::new()).await.unwrap();
    let batch = stream.next().await.unwrap().unwrap();
    assert_eq!(batch.checkpoint().sequence_number(), Some(1));
    assert!(batch.checkpoint().event_stream_terminal());

    drop(lease);
    let replacement_gate = RegistrationGate::new();
    let replacement = registrar
        .register_language(
            registration(2, Arc::new(AtomicUsize::new(0))),
            replacement_gate.clone(),
        )
        .unwrap();
    replacement_gate.commit();
    assert!(
        calls
            .restore_deferred(batch.checkpoint().clone())
            .await
            .is_err()
    );

    drop(replacement);
    drop(registrar);
    drop(calls);
    assert!(router.dispose().await.is_clean());
    assert!(credentials.dispose().await.is_clean());
}

#[tokio::test]
async fn withdrawal_drops_nested_provider_leases_outside_the_registry_lock() {
    let runtime = Runtime::default();
    let credentials = runtime
        .root()
        .apply(
            linked("rsi.credentials", Arc::new(MemoryCredentialsFactory)),
            Value::Null,
        )
        .await
        .unwrap();
    let router = runtime
        .root()
        .apply(
            linked("rsi.ai.core", Arc::new(LanguageRouterFactory)),
            Value::Null,
        )
        .await
        .unwrap();
    let registrar = runtime
        .root()
        .lookup_local::<LanguageRegistrarContract>()
        .unwrap();
    let registration = |name: &str, nested| {
        Arc::new(
            ProviderRegistration::builder(name, "nested-lease-test")
                .unwrap()
                .with_config_generation(1)
                .with_language(EnumeratedAdapter(
                    rsi_ai_protocol::LanguageModelProfiles::default(),
                    nested,
                    Arc::new(AtomicUsize::new(0)),
                ))
                .build()
                .unwrap(),
        )
    };
    let child = registrar
        .register_language(registration("child", None), RegistrationGate::new())
        .unwrap();
    let parent = registrar
        .register_language(registration("parent", Some(child)), RegistrationGate::new())
        .unwrap();
    let (sent, completed) = std::sync::mpsc::channel();
    let worker = std::thread::spawn(move || {
        drop(parent);
        sent.send(()).unwrap();
    });
    completed
        .recv_timeout(std::time::Duration::from_secs(2))
        .expect("nested provider withdrawal must not deadlock");
    worker.join().unwrap();
    // Both coordinates are available again; stale identities cannot retain a route.
    let replacement = registrar
        .register_language(registration("child", None), RegistrationGate::new())
        .unwrap();
    drop(replacement);
    drop(registrar);
    assert!(router.dispose().await.is_clean());
    assert!(credentials.dispose().await.is_clean());
}
