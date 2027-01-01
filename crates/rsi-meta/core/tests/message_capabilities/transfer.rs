use super::*;

#[derive(Debug)]
struct RetainTransfer(Arc<Mutex<Option<Capability>>>);
#[async_trait]
impl ServiceEndpoint for RetainTransfer {
    async fn serve(&self, _: InvocationContext, mut channel: ProviderChannel<'_>) -> Result<()> {
        let (_, mut caps) = channel.recv().await.unwrap().into_parts();
        *self.0.lock().unwrap() = caps.pop();
        channel.send(Message::new(b"retained".as_slice())).await
    }
}

#[derive(Debug)]
struct LoadingTransfer {
    entered: Arc<Notify>,
    release: Arc<Notify>,
    fail: bool,
}
#[async_trait]
impl PluginFactory for LoadingTransfer {
    fn prepare(&self, config: &ConfigValue) -> Result<PreparedActivation> {
        Ok(
            PreparedActivation::new(config.clone()).requiring(Requirement::new(
                "relay",
                "test.relay",
                support::V1,
            )),
        )
    }
    async fn activate(&self, plan: ActivationPlan) -> Result<()> {
        let (_, capability) = plan.context().provide_and_capture(
            "echo",
            "test.echo",
            support::V1,
            Arc::new(CallerRecordingEcho {
                callers: Arc::default(),
            }),
        )?;
        assert_eq!(
            capability
                .invoke(Message::new(b"self".as_slice()))
                .await?
                .as_bytes(),
            b"self"
        );
        plan.inject("relay")
            .unwrap()
            .invoke(Message::from_parts(
                b"transfer".as_slice(),
                vec![capability],
            ))
            .await?;
        self.entered.notify_one();
        self.release.notified().await;
        if self.fail {
            Err(MetaError::Activation("fixture failure".into()))
        } else {
            Ok(())
        }
    }
}

#[tokio::test]
async fn transferred_loading_supply_waits_for_provider_publication() {
    for fail in [false, true] {
        let runtime = Runtime::default();
        let captured = Arc::new(Mutex::new(None));
        let _relay = support::install_provider(
            &runtime,
            "retain-relay",
            "relay",
            Arc::new(RetainTransfer(captured.clone())),
        )
        .await;
        let entered = Arc::new(Notify::new());
        let release = Arc::new(Notify::new());
        let factory = crate::resolved(Arc::new(LoadingTransfer {
            entered: entered.clone(),
            release: release.clone(),
            fail,
        }));
        let activating = tokio::spawn({
            let root = runtime.root();
            async move { root.apply(factory, Value::Null).await }
        });
        entered.notified().await;
        let capability = captured.lock().unwrap().take().unwrap();
        assert!(matches!(
            capability.open(),
            Err(MetaError::StaleService { .. })
        ));
        release.notify_one();
        if fail {
            drop(capability);
            let provider = activating.await.unwrap().unwrap();
            assert!(matches!(
                provider.snapshot().state,
                rsi_meta::FiberState::Failed(_)
            ));
        } else {
            let _provider = activating.await.unwrap().unwrap();
            assert_eq!(
                capability
                    .invoke(Message::new(b"published".as_slice()))
                    .await
                    .unwrap()
                    .as_bytes(),
                b"published"
            );
            drop(capability);
        }
        assert!(runtime.shutdown().await.is_clean());
    }
}

#[derive(Debug)]
struct CallerRecordingEcho {
    callers: Arc<Mutex<Vec<FiberId>>>,
}

#[async_trait]
impl ServiceEndpoint for CallerRecordingEcho {
    async fn serve(
        &self,
        invocation: InvocationContext,
        mut channel: ProviderChannel<'_>,
    ) -> Result<()> {
        self.callers
            .lock()
            .expect("caller log poisoned")
            .push(invocation.immediate_caller());
        let request = channel.recv().await.expect("echo request");
        channel.send(request).await
    }
}

#[derive(Debug)]
struct ForwardingRelay;

#[async_trait]
impl ServiceEndpoint for ForwardingRelay {
    async fn serve(&self, _: InvocationContext, mut channel: ProviderChannel<'_>) -> Result<()> {
        let request = channel.recv().await.expect("relay request");
        let (_, mut capabilities) = request.into_parts();
        let capability = capabilities.pop().expect("one transferred capability");
        assert!(capabilities.is_empty());

        let nested = capability
            .invoke(Message::new(b"from-provider".as_slice()))
            .await?;
        assert_eq!(nested.as_bytes(), b"from-provider");
        channel
            .send(Message::from_parts(
                b"returned".as_slice(),
                vec![capability],
            ))
            .await
    }
}

#[tokio::test]
async fn request_and_response_transfer_rebind_the_exact_call_context() {
    let runtime = Runtime::default();
    let callers = Arc::new(Mutex::new(Vec::new()));
    let _echo_provider = support::install_provider(
        &runtime,
        "cap-echo-provider",
        "echo",
        Arc::new(CallerRecordingEcho {
            callers: Arc::clone(&callers),
        }),
    )
    .await;
    let relay_provider = support::install_provider(
        &runtime,
        "cap-relay-provider",
        "relay",
        Arc::new(ForwardingRelay),
    )
    .await;
    let (consumer, capture) =
        support::install_consumer(&runtime, "cap-transfer-consumer", vec!["echo", "relay"]).await;
    let echo = capture.capabilities[0].clone();
    let relay = capture.capabilities[1].clone();
    assert_eq!(runtime.resource_snapshot().capability_entries.current, 2);
    let response = relay
        .invoke(Message::from_parts(b"transfer".as_slice(), vec![echo]))
        .await
        .unwrap();
    assert_eq!(response.as_bytes(), b"returned");
    assert_eq!(response.capabilities().len(), 1);
    assert_eq!(response.capabilities()[0].key().as_str(), "echo");
    assert_eq!(runtime.resource_snapshot().capability_entries.current, 2);

    let final_response = response.capabilities()[0]
        .invoke(Message::new(b"from-caller".as_slice()))
        .await
        .unwrap();
    assert_eq!(final_response.as_bytes(), b"from-caller");
    assert_eq!(
        *callers.lock().expect("caller log poisoned"),
        vec![relay_provider.id(), consumer.id()],
        "request capabilities must bind to the provider Context and returned capabilities to the caller Context",
    );
}

#[tokio::test]
async fn issuer_retirement_drains_a_transferred_call_but_leaves_its_inbox_to_the_holder() {
    let runtime = Runtime::default();
    let captured = Arc::new(Mutex::new(None));
    support::install_provider(
        &runtime,
        "retain-relay",
        "relay",
        Arc::new(RetainTransfer(Arc::clone(&captured))),
    )
    .await;
    support::install_provider(
        &runtime,
        "cap-echo",
        "echo",
        Arc::new(CallerRecordingEcho {
            callers: Arc::default(),
        }),
    )
    .await;
    let (issuer, capture) =
        support::install_consumer(&runtime, "issuer", vec!["echo", "relay"]).await;
    capture.capabilities[1]
        .invoke(Message::from_parts(
            b"transfer".as_slice(),
            vec![capture.capabilities[0].clone()],
        ))
        .await
        .unwrap();
    drop(capture);

    let transferred = captured.lock().unwrap().take().unwrap();
    let mut call = transferred.open().unwrap();
    let detached = transferred.clone().detach();
    let retiring = tokio::spawn(async move { issuer.dispose().await });
    let deadline = std::time::Duration::from_secs(2);
    tokio::time::timeout(deadline, async {
        while detached.upgrade().is_ok() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("issuer did not revoke the transferred entry");
    assert_eq!(transferred.open().unwrap_err(), MetaError::StaleCapability);
    assert!(!retiring.is_finished());

    call.send(Message::new(b"admitted".as_slice()))
        .await
        .unwrap();
    call.finish();
    assert!(
        tokio::time::timeout(deadline, retiring)
            .await
            .expect("issuer waited for a different holder's inbox")
            .unwrap()
            .is_clean()
    );
    assert_eq!(runtime.resource_snapshot().service_calls.current, 1);
    assert_eq!(call.recv().await.unwrap().unwrap().as_bytes(), b"admitted");
    assert!(call.recv().await.unwrap().is_none());
    drop((call, transferred, detached));
    assert!(runtime.shutdown().await.is_clean());
}

#[derive(Debug)]
struct ExportSelf;

#[async_trait]
impl ServiceEndpoint for ExportSelf {
    async fn serve(
        &self,
        invocation: InvocationContext,
        mut channel: ProviderChannel<'_>,
    ) -> Result<()> {
        let request = channel.recv().await.unwrap();
        let response = if request.as_bytes() == b"export" {
            Message::from_parts(
                vec![],
                vec![invocation.provider_context().service("export")?],
            )
        } else {
            request
        };
        channel.send(response).await
    }
}

#[tokio::test]
async fn provider_without_injections_keeps_its_transferred_call_gate_through_cleanup() {
    let runtime = Runtime::default();
    let _export =
        support::install_provider(&runtime, "export", "export", Arc::new(ExportSelf)).await;
    let (holder, capture) = support::install_consumer(&runtime, "holder", vec![]).await;
    let received = Arc::new(Mutex::new(None));
    let supply = capture
        .context
        .provide(
            "relay",
            "test.relay",
            support::V1,
            Arc::new(RetainTransfer(received.clone())),
        )
        .unwrap();
    let (_client, client) =
        support::install_consumer(&runtime, "forwarder", vec!["export", "relay"]).await;
    let exported = client.capabilities[0]
        .invoke(Message::new(b"export".as_slice()))
        .await
        .unwrap();
    client.capabilities[1].invoke(exported).await.unwrap();
    let transferred = received.lock().unwrap().take().unwrap();
    assert!(supply.dispose().await.is_clean());
    let cleanup = transferred.clone();
    capture
        .context
        .defer(
            "last use",
            Box::new(move || {
                Box::pin(async move {
                    let reply = cleanup
                        .invoke(Message::new(b"cleanup".as_slice()))
                        .await
                        .unwrap();
                    assert_eq!(reply.as_bytes(), b"cleanup");
                    Ok(())
                })
            }),
        )
        .unwrap();
    assert!(holder.dispose().await.is_clean());
    assert!(matches!(
        transferred.open(),
        Err(MetaError::StaleContext { .. })
    ));
    drop((client, transferred));
    assert!(runtime.shutdown().await.is_clean());
}
