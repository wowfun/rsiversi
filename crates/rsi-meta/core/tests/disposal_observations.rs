#![cfg(feature = "parity-counters")]

use async_trait::async_trait;
use rsi_meta::{
    ActivationPlan, LocalContract, LocalSupplyHandle, PluginFactory, PreparedActivation, Result,
    Runtime,
};
use serde_json::Value;
use std::sync::{Arc, OnceLock};

#[path = "support/resolver.rs"]
mod resolver;

#[derive(Debug, Default)]
struct Provider(OnceLock<LocalSupplyHandle>);

impl LocalContract for Provider {
    const KEY: &'static str = "test.disposal";
    type Service = ();
}

#[async_trait]
impl PluginFactory for Provider {
    fn prepare(&self, _: &Value) -> Result<PreparedActivation> {
        Ok(PreparedActivation::unchanged())
    }
    async fn activate(&self, plan: ActivationPlan) -> Result<()> {
        let supply = plan.context().provide_local::<Self>(Arc::new(()))?;
        self.0.set(supply).unwrap();
        Ok(())
    }
}

#[tokio::test]
async fn joining_completed_disposals_reads_the_published_results_without_locking() {
    let runtime = Runtime::default();
    let provider = Arc::new(Provider::default());
    let fiber = runtime
        .root()
        .apply(resolver::resolved(provider.clone()), Value::Null)
        .await
        .unwrap();
    let supply = provider.0.get().unwrap();
    assert!(supply.dispose().await.is_clean());
    assert!(fiber.dispose().await.is_clean());
    rsi_counters::snapshot(true);
    assert!(supply.dispose().await.is_clean());
    let supply_locks = rsi_counters::snapshot(true)[0];
    assert!(fiber.dispose().await.is_clean());
    let fiber_locks = rsi_counters::snapshot(true)[0];
    assert!(runtime.shutdown().await.is_clean());
    assert_eq!((supply_locks, fiber_locks), (0, 0));
}
