#![cfg(feature = "parity-counters")]

use async_trait::async_trait;
use rsi_meta::{
    ActivationPlan, MetaError, PluginFactory, PreparedActivation, Result, Runtime, RuntimeLimits,
    TopologyLimits,
};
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
async fn a_full_runtime_attempts_one_preparation_slot_and_one_fiber_reservation() {
    let runtime = Runtime::new(RuntimeLimits {
        topology: TopologyLimits {
            maximum_fibers: 1,
            maximum_fiber_depth: 1,
            ..TopologyLimits::default()
        },
        ..RuntimeLimits::default()
    })
    .unwrap();
    let root = runtime.root();
    rsi_counters::snapshot(true);
    let isolated = root
        .clone()
        .isolate("echo", rsi_meta::IsolationId(1))
        .unwrap();
    let initial = rsi_counters::snapshot(true)[rsi_counters::Category::Budgets as usize];
    let _changed = isolated.isolate("echo", rsi_meta::IsolationId(2)).unwrap();
    let replacement = rsi_counters::snapshot(true)[rsi_counters::Category::Budgets as usize];
    assert_eq!(
        (initial, replacement),
        (3, 1),
        "only new keys reserve entries and bytes"
    );

    let position = root.child_position().unwrap();
    let selected = root.with_child_position(&position).unwrap();
    let root_locks = rsi_counters::snapshot(true)[rsi_counters::Category::Locking as usize];

    let prepare = || runtime.prepare(resolver::resolved(Arc::new(Empty)), Value::Null);
    rsi_counters::snapshot(true);
    let ready = prepare().unwrap();
    let admission_locks = rsi_counters::snapshot(true)[rsi_counters::Category::Locking as usize];

    rsi_counters::snapshot(true);
    assert!(matches!(
        prepare(),
        Err(MetaError::CapacityExhausted { resource: "fibers" })
    ));
    let budgets = rsi_counters::snapshot(true)[rsi_counters::Category::Budgets as usize];
    let at_capacity = runtime.resource_snapshot();
    assert_eq!(at_capacity.fibers.rejected, 1);
    assert_eq!(at_capacity.preparations.current, 0);
    assert_eq!(at_capacity.preparations.rejected, 0);
    assert_eq!(at_capacity.preparations.high_watermark, 1);

    drop(ready);
    drop(selected);
    drop(position);
    assert!(runtime.shutdown().await.is_clean());
    assert_eq!(budgets, 2);
    assert_eq!(admission_locks, 0);
    assert_eq!(
        root_locks, 1,
        "only the order registry owns root reservations"
    );
}
