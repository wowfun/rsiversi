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
mod support;

#[derive(Debug, Default)]
struct Provider {
    capture: OnceLock<(LocalSupplyHandle, Context)>,
    setup: usize,
}

fn provide(context: &Context, count: usize) -> Result<()> {
    for i in 0..count {
        context.provide(
            format!("echo-{i}"),
            "test.echo",
            rsi_meta::ContractVersion(1),
            Arc::new(support::Echo),
        )?;
    }
    Ok(())
}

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
            provide(plan.context(), self.setup)?;
            self.capture.set((supply, plan.context().clone())).unwrap();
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

#[derive(Clone, Copy, Default)]
struct Effects {
    records: u64,
    listeners: u64,
    setup: usize,
    active: usize,
}

async fn retirement_locks(effects: Effects) -> u64 {
    use rsi_counters::{Category::Locking, snapshot};
    let Effects {
        records,
        listeners,
        setup,
        active,
    } = effects;
    let runtime = Runtime::default();
    let provider = Arc::new(Provider {
        setup,
        ..Provider::default()
    });
    let fiber = runtime
        .root()
        .apply(resolver::resolved(provider.clone()), Value::Null)
        .await
        .unwrap();
    let (_, context) = provider.capture.get().unwrap();
    provide(context, active).unwrap();
    assert_eq!(
        runtime.resource_snapshot().services.current,
        1 + setup + active
    );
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
    assert_eq!(runtime.resource_snapshot().services.current, 0);
    assert!(runtime.shutdown().await.is_clean());
    locks
}

async fn assert_retirement_lock_counts() {
    let empty = Effects::default();
    let baseline = retirement_locks(empty).await;
    let one = retirement_locks(Effects {
        listeners: 1,
        ..empty
    })
    .await;
    let eight = retirement_locks(Effects {
        listeners: 8,
        ..empty
    })
    .await;
    eprintln!("Retirement locks for 0/1/8 listeners {baseline}/{one}/{eight}");
    assert_eq!(
        eight - one,
        7,
        "one effect record guard per additional listener"
    );
    let eight = retirement_locks(Effects {
        records: 8,
        ..empty
    })
    .await;
    assert_eq!(eight - baseline, 8, "one record guard per cleanup");
    let one = retirement_locks(Effects { setup: 1, ..empty }).await;
    let eight = retirement_locks(Effects { setup: 8, ..empty }).await;
    assert!(
        eight <= one + 7,
        "only the endpoint guard scales for setup supplies, got {one} and {eight}"
    );
    let one = retirement_locks(Effects { active: 1, ..empty }).await;
    let eight = retirement_locks(Effects { active: 8, ..empty }).await;
    assert!(
        eight <= one + 14,
        "only the effect and endpoint guards scale for active supplies, got {one} and {eight}"
    );
}

#[tokio::test]
async fn publication_and_completed_disposals_do_not_reenter_the_registry() {
    use rsi_counters::{Category::Locking, snapshot};
    assert_retirement_lock_counts().await;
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
    let (supply, context) = provider.capture.get().unwrap();
    let credential = context.registration_context().unwrap();
    assert_eq!(
        snapshot(true)[Locking as usize],
        0,
        "an activation Context already belongs to its generation"
    );
    assert!(runtime.root().lookup_local::<Provider>().is_some());
    snapshot(true);
    assert!(context.lookup_local::<Provider>().is_some());
    assert_eq!(
        snapshot(true)[Locking as usize],
        1,
        "only the slot registry"
    );
    assert!(supply.dispose().await.is_clean());
    snapshot(true);
    assert!(context.lookup_local::<Provider>().is_none());
    let miss = snapshot(true);
    assert_eq!(miss[Locking as usize], 1);
    assert_eq!(miss[rsi_counters::Category::Verification as usize], 0);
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
    assert!(context.registration_context().is_err());
    assert!(
        credential
            .register("stale", |_| Ok(()), |_| Ok(()))
            .is_err()
    );
    assert!(runtime.shutdown().await.is_clean());
    assert_eq!(runtime.resource_snapshot().services.current, 0);
    assert_eq!((supply_locks, effect_locks, fiber_locks), (0, 0, 0));
    assert_eq!(
        publishing, passive,
        "a staged supply needs no second registry pass"
    );
}
