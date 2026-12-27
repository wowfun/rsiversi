#![cfg(feature = "parity-counters")]

use async_trait::async_trait;
use rsi_meta::{ActivationPlan, Context, PluginFactory, PreparedActivation, Result, Runtime};
use serde_json::Value;
use std::sync::{Arc, Mutex, OnceLock};

#[path = "support/resolver.rs"]
mod resolver;

#[derive(Debug, Default)]
struct Plugin {
    observed: OnceLock<(Context, u64)>,
    log: Arc<Mutex<Vec<&'static str>>>,
}

fn locks() -> u64 {
    rsi_counters::snapshot(true)[rsi_counters::Category::Locking as usize]
}

#[async_trait]
impl PluginFactory for Plugin {
    fn prepare(&self, _: &Value) -> Result<PreparedActivation> {
        Ok(PreparedActivation::unchanged())
    }

    async fn activate(&self, plan: ActivationPlan) -> Result<()> {
        let context = plan.context();
        let log = Arc::clone(&self.log);
        locks();
        context.defer(
            "setup",
            Box::new(move || {
                Box::pin(async move {
                    log.lock().unwrap().push("setup");
                    Ok(())
                })
            }),
        )?;
        self.observed.set((context.clone(), locks())).unwrap();
        Ok(())
    }
}

#[tokio::test]
async fn setup_append_and_active_admission_each_visit_their_owner_once() {
    let runtime = Runtime::default();
    let plugin = Arc::new(Plugin::default());
    let fiber = runtime
        .root()
        .apply(resolver::resolved(plugin.clone()), Value::Null)
        .await
        .unwrap();
    let (context, setup) = plugin.observed.get().unwrap();
    locks();
    let mut effect = context.begin_effect("active").unwrap();
    let active = locks();
    let log = Arc::clone(&plugin.log);
    effect
        .defer(
            "dynamic",
            Box::new(move || {
                Box::pin(async move {
                    log.lock().unwrap().push("dynamic");
                    Ok(())
                })
            }),
        )
        .unwrap();
    effect.commit().unwrap();
    assert!(fiber.dispose().await.is_clean());
    assert!(runtime.shutdown().await.is_clean());
    assert_eq!(*plugin.log.lock().unwrap(), ["dynamic", "setup"]);
    assert_eq!(runtime.resource_snapshot().effects.current, 0);
    assert_eq!(runtime.resource_snapshot().effect_transactions.current, 0);
    // Append holds the record. Dynamic begin visits the registry and Fiber.
    assert_eq!((*setup, active), (1, 2));
}
