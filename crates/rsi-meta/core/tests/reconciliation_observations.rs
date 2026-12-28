#![cfg(feature = "parity-counters")]

use async_trait::async_trait;
use rsi_meta::{ActivationPlan, FiberState, PluginFactory, PreparedActivation, Result, Runtime};
use serde_json::Value;
use std::sync::Arc;

#[path = "support/resolver.rs"]
mod resolver;

#[derive(Debug)]
struct Empty;

#[async_trait]
impl PluginFactory for Empty {
    fn prepare(&self, _: &Value) -> Result<PreparedActivation> {
        Ok(PreparedActivation::unchanged())
    }

    async fn activate(&self, _: ActivationPlan) -> Result<()> {
        Ok(())
    }
}

#[tokio::test]
async fn initial_apply_uses_one_attempt_and_a_completed_ticket_needs_no_lock() {
    let runtime = Runtime::default();
    let root = runtime.root();
    let prepared = runtime
        .prepare(resolver::resolved(Arc::new(Empty)), Value::Null)
        .unwrap();
    let mut changes = runtime.subscribe();
    let mut apply = std::pin::pin!(root.apply_prepared(prepared));
    assert!(futures_util::poll!(&mut apply).is_pending());
    tokio::time::timeout(std::time::Duration::from_secs(2), async {
        while !runtime
            .snapshot()
            .fibers
            .iter()
            .any(|f| f.state == FiberState::Active)
        {
            changes.changed().await.unwrap();
        }
    })
    .await
    .unwrap();
    rsi_counters::snapshot(true);
    let fiber = apply.await.unwrap();
    let locks = rsi_counters::snapshot(true)[rsi_counters::Category::Locking as usize];
    assert_eq!(fiber.snapshot().state, FiberState::Active);
    assert!(fiber.dispose().await.is_clean());
    let prepared = runtime
        .prepare(resolver::resolved(Arc::new(Empty)), Value::Null)
        .unwrap();
    rsi_counters::snapshot(true);
    let fresh = root.apply_prepared(prepared).await.unwrap();
    let fresh_locks = rsi_counters::snapshot(true)[rsi_counters::Category::Locking as usize];
    assert_eq!(fresh.snapshot().state, FiberState::Active);
    assert!(fresh.dispose().await.is_clean());
    assert!(runtime.shutdown().await.is_clean());
    assert_eq!(runtime.resource_snapshot().fibers.current, 0);
    assert_eq!(runtime.resource_snapshot().scheduler_workers.current, 0);
    assert_eq!(locks, 0);
    assert!(
        fresh_locks <= 11,
        "initial application took {fresh_locks} locks"
    );
}
