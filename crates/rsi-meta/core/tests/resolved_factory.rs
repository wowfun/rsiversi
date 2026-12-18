use async_trait::async_trait;
use rsi_meta::{
    ActivationPlan, FactoryIdentity, FiberState, PluginFactory, PluginId, PreparedActivation,
    ResolvedFactory, Result, Runtime, UpdateMode,
};
use serde_json::Value;
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

#[derive(Debug)]
struct IdentityFreeFactory {
    activated: Arc<AtomicBool>,
}

#[async_trait]
impl PluginFactory for IdentityFreeFactory {
    fn prepare(&self, _: &Value) -> Result<PreparedActivation> {
        Ok(PreparedActivation::unchanged())
    }

    async fn activate(&self, _plan: ActivationPlan) -> Result<()> {
        self.activated.store(true, Ordering::Release);
        Ok(())
    }
}

#[tokio::test]
async fn caller_resolves_immutable_factory_identity_before_plugin_execution() {
    let activated = Arc::new(AtomicBool::new(false));
    let runtime = Runtime::default();
    let resolved = ResolvedFactory::linked(
        PluginId::new("test.resolved-factory"),
        "revision-7",
        UpdateMode::Replayable,
        Arc::new(IdentityFreeFactory {
            activated: Arc::clone(&activated),
        }),
    );

    let fiber = runtime.root().apply(resolved, Value::Null).await.unwrap();

    assert_eq!(fiber.snapshot().state, FiberState::Active);
    assert_eq!(
        fiber.snapshot().factory,
        FactoryIdentity::Linked {
            plugin: PluginId::new("test.resolved-factory"),
            revision: "revision-7".to_owned(),
        }
    );
    assert!(activated.load(Ordering::Acquire));
    assert!(runtime.shutdown().await.is_complete());
}

#[tokio::test]
async fn unchanged_config_is_charged_once_until_preparation_is_dropped() {
    let runtime = Runtime::default();
    let desired = serde_json::json!({"large": "x".repeat(32768)});
    let bytes = "shared".len() + "1".len() + serde_json::to_vec(&desired).unwrap().len();
    let prepared = runtime
        .prepare(
            ResolvedFactory::linked(
                "shared",
                "1",
                UpdateMode::Replayable,
                Arc::new(IdentityFreeFactory {
                    activated: Arc::new(AtomicBool::new(false)),
                }),
            ),
            desired,
        )
        .unwrap();
    let held = runtime.resource_snapshot().retained_plugin_bytes.current;
    drop(prepared);
    assert_eq!(runtime.resource_snapshot().retained_plugin_bytes.current, 0);
    assert!(runtime.shutdown().await.is_complete());
    assert_eq!(held, bytes);
}

#[derive(Debug, Default)]
struct RecordDesired(std::sync::Mutex<Vec<(bool, u64)>>);

#[async_trait]
impl PluginFactory for RecordDesired {
    fn prepare(&self, desired: &Value) -> Result<PreparedActivation> {
        let address = std::ptr::from_ref(desired).addr();
        Ok(PreparedActivation::unchanged_with_state(
            address,
            size_of::<usize>(),
        ))
    }

    async fn activate(&self, mut plan: ActivationPlan) -> Result<()> {
        let address = plan.take_state::<usize>()?;
        let config = plan.config().as_ref();
        self.0.lock().unwrap().push((
            address == std::ptr::from_ref(config).addr(),
            config.as_u64().unwrap(),
        ));
        Ok(())
    }
}

#[tokio::test]
async fn unchanged_config_shares_the_current_revision_with_activation() {
    let runtime = Runtime::default();
    let factory = Arc::new(RecordDesired::default());
    let fiber = runtime
        .root()
        .apply(
            ResolvedFactory::linked("shared", "1", UpdateMode::Replayable, factory.clone()),
            Value::from(1),
        )
        .await
        .unwrap();
    fiber.reconfigure(Value::from(2)).await.unwrap();
    assert!(runtime.shutdown().await.is_complete());
    assert_eq!(runtime.resource_snapshot().retained_plugin_bytes.current, 0);
    assert_eq!(*factory.0.lock().unwrap(), [(true, 1), (true, 2)]);
}

#[tokio::test]
async fn malformed_factory_provenance_is_rejected_before_plugin_execution() {
    for identity in [
        FactoryIdentity::linked("test.invalid", ""),
        FactoryIdentity::native("test.invalid", "not-a-sha256"),
    ] {
        let activated = Arc::new(AtomicBool::new(false));
        let runtime = Runtime::default();
        let result = runtime
            .root()
            .apply(
                ResolvedFactory::new(
                    identity,
                    UpdateMode::Replayable,
                    Arc::new(IdentityFreeFactory {
                        activated: Arc::clone(&activated),
                    }),
                ),
                Value::Null,
            )
            .await;
        assert!(result.is_err());
        assert!(!activated.load(Ordering::Acquire));
        assert!(runtime.shutdown().await.is_complete());
    }
}
