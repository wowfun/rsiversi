#![cfg(feature = "parity-counters")]

use async_trait::async_trait;
use rsi_meta::{
    ActivationPlan, Context, Emit, EmitEventHandler, LocalContract, LocalEvent, LocalEventOptions,
    LocalSupplyHandle, PluginFactory, PreparedActivation, Result, Runtime,
};
use serde_json::Value;
use std::sync::{Arc, OnceLock};

#[path = "support/resolver.rs"]
mod resolver;

#[derive(Debug, Default)]
struct Provider(OnceLock<(LocalSupplyHandle, Context)>);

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
        if plan.config().is_null() {
            let supply = plan.context().provide_local::<Self>(Arc::new(()))?;
            self.0.set((supply, plan.context().clone())).unwrap();
        }
        rsi_counters::snapshot(true);
        Ok(())
    }
}

#[derive(Debug)]
struct Notice;

impl LocalEvent for Notice {
    const KEY: &'static str = "test.notice";
    type Value = ();
    type Error = std::convert::Infallible;
    type Mode = Emit;
}

impl EmitEventHandler<Notice> for Notice {
    fn handle(&self, (): &()) {}
}

async fn retirement_locks(records: u64, listeners: u64) -> u64 {
    use rsi_counters::{Category::Locking, snapshot};
    let runtime = Runtime::default();
    let provider = Arc::new(Provider::default());
    let fiber = runtime
        .root()
        .apply(resolver::resolved(provider.clone()), Value::Null)
        .await
        .unwrap();
    let (_, context) = provider.0.get().unwrap();
    let calls = Arc::new(std::sync::atomic::AtomicU64::new(0));
    for _ in 0..records {
        let calls = Arc::clone(&calls);
        context
            .defer(
                "cleanup",
                Box::new(move || {
                    Box::pin(async move {
                        calls.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                        Ok(())
                    })
                }),
            )
            .unwrap();
    }
    for _ in 0..listeners {
        context
            .on_emit::<Notice, _>(Arc::new(Notice), LocalEventOptions::default())
            .unwrap();
    }
    snapshot(true);
    assert!(fiber.dispose().await.is_clean());
    let locks = snapshot(true)[Locking as usize];
    assert_eq!(calls.load(std::sync::atomic::Ordering::Relaxed), records);
    assert_eq!(runtime.resource_snapshot().effects.current, 0);
    assert_eq!(runtime.resource_snapshot().listeners.current, 0);
    assert!(runtime.shutdown().await.is_clean());
    locks
}

#[tokio::test]
async fn publication_and_completed_disposals_do_not_reenter_the_registry() {
    use rsi_counters::{Category::Locking, snapshot};
    let baseline = retirement_locks(0, 0).await;
    let one = retirement_locks(0, 1).await;
    let eight = retirement_locks(0, 8).await;
    eprintln!("Retirement locks for 0/1/8 listeners {baseline}/{one}/{eight}");
    assert_eq!(
        eight - one,
        7,
        "one effect record guard per additional listener"
    );
    assert_eq!(
        retirement_locks(8, 0).await - baseline,
        8,
        "one record guard per cleanup"
    );
    let runtime = Runtime::default();
    let control = runtime
        .root()
        .apply(
            resolver::resolved(Arc::new(Provider::default())),
            Value::Bool(false),
        )
        .await
        .unwrap();
    let passive = snapshot(true)[Locking as usize];
    assert!(control.dispose().await.is_clean());
    let provider = Arc::new(Provider::default());
    let fiber = runtime
        .root()
        .apply(resolver::resolved(provider.clone()), Value::Null)
        .await
        .unwrap();
    let publishing = snapshot(true)[Locking as usize];
    let (supply, context) = provider.0.get().unwrap();
    assert!(runtime.root().lookup_local::<Provider>().is_some());
    assert!(supply.dispose().await.is_clean());
    snapshot(true);
    let dynamic = context.provide_local::<Provider>(Arc::new(())).unwrap();
    let added = snapshot(true)[Locking as usize];
    let baseline = runtime.resource_snapshot();
    assert!(matches!(
        context.provide_local::<Provider>(Arc::new(())),
        Err(rsi_meta::MetaError::DuplicateLocalProvider { .. })
    ));
    let refused = runtime.resource_snapshot();
    assert_eq!(refused.services.current, baseline.services.current);
    assert_eq!(refused.effects.current, baseline.effects.current);
    assert_eq!(
        refused.effect_transactions.current,
        baseline.effect_transactions.current
    );
    assert_eq!(added, 2, "one registry guard and one generation guard");
    assert!(dynamic.dispose().await.is_clean());
    assert!(fiber.dispose().await.is_clean());
    rsi_counters::snapshot(true);
    assert!(supply.dispose().await.is_clean());
    let supply_locks = snapshot(true)[Locking as usize];
    assert!(dynamic.dispose().await.is_clean());
    let effect_locks = snapshot(true)[Locking as usize];
    assert!(fiber.dispose().await.is_clean());
    let fiber_locks = snapshot(true)[Locking as usize];
    assert!(runtime.shutdown().await.is_clean());
    assert_eq!(runtime.resource_snapshot().services.current, 0);
    assert_eq!((supply_locks, effect_locks, fiber_locks), (0, 0, 0));
    assert_eq!(
        publishing, passive,
        "a staged supply needs no second registry pass"
    );
}
