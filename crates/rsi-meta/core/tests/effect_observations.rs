#![cfg(feature = "parity-counters")]

use async_trait::async_trait;
use rsi_meta::{
    ActivationPlan, Context, Emit, EmitEventHandler, LocalEvent, LocalEventOptions, PluginFactory,
    PreparedActivation, Result, Runtime,
};
use serde_json::Value;
use std::sync::{Arc, Mutex, OnceLock};

#[path = "support/resolver.rs"]
mod resolver;

#[derive(Debug)]
struct Tick;
impl LocalEvent for Tick {
    const KEY: &'static str = "test.tick";
    type Value = ();
    type Error = std::convert::Infallible;
    type Mode = Emit;
}
impl EmitEventHandler<Tick> for Tick {
    fn handle(&self, (): &()) {}
}

#[derive(Debug, Default)]
struct Plugin {
    observed: OnceLock<(Context, u64, u64, u64)>,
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
        let first = rsi_counters::snapshot(true);
        assert_eq!(
            first[rsi_counters::Category::Budgets as usize],
            2,
            "only the label and Runtime entry limit can reject the first setup cleanup"
        );
        let setup = first[rsi_counters::Category::Locking as usize];
        let tick = context.on_emit::<Tick, _>(Arc::new(Tick), LocalEventOptions::default())?;
        let listener = locks();
        assert!(tick.dispose().await.is_clean());
        let withdrawal = rsi_counters::snapshot(true);
        assert_eq!(
            withdrawal[rsi_counters::Category::Verification as usize],
            1,
            "remove from the exact owner once"
        );
        let registrar = context.registration_context()?;
        locks();
        let (position, lease) = registrar.register("setup entry", |_| Ok(()), Ok)?;
        let loading = locks();
        assert!(position.is_admitting());
        assert!(lease.dispose().await.is_clean());
        assert_eq!(locks(), 2, "one removal guard and one setup detach");
        assert!(!position.is_admitting());
        self.observed
            .set((context.clone(), setup, listener, loading))
            .unwrap();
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
    let (context, setup, listener, loading) = plugin.observed.get().unwrap();
    locks();
    let mut effect = context.begin_effect("active").unwrap();
    let opened = rsi_counters::snapshot(true);
    let active = opened[rsi_counters::Category::Locking as usize];
    assert_eq!(
        opened[rsi_counters::Category::Budgets as usize],
        3,
        "a dynamic transaction checks the label and both limits"
    );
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
    assert_eq!(
        rsi_counters::snapshot(true)[rsi_counters::Category::Budgets as usize],
        3,
        "a dynamic transaction's first cleanup checks the label and both limits"
    );
    effect.commit().unwrap();
    let handle = context.begin_effect("explicit").unwrap().commit().unwrap();
    locks();
    assert!(handle.dispose().await.is_clean());
    let disposed = rsi_counters::snapshot(true);
    assert_eq!(
        (
            disposed[rsi_counters::Category::Locking as usize],
            disposed[rsi_counters::Category::Verification as usize],
        ),
        (3, 1),
        "the effect identifies its owner directly, leaving two generation guards and one record drain"
    );
    assert!(handle.dispose().await.is_clean());
    assert_eq!(locks(), 0, "a completed handle only joins its result");
    let registrar = context.registration_context().unwrap();
    locks();
    let (position, lease) = registrar.register("entry", |_| Ok(()), Ok).unwrap();
    let registration = rsi_counters::snapshot(true);
    assert!(position.is_admitting());
    assert!(lease.dispose().await.is_clean());
    assert!(!position.is_admitting());
    locks();
    drop(lease);
    let retired = locks();
    assert!(fiber.dispose().await.is_clean());
    locks();
    assert!(context.registration_context().is_err());
    let missing = rsi_counters::snapshot(true);
    assert_eq!(missing[rsi_counters::Category::Verification as usize], 1);
    assert!(runtime.shutdown().await.is_clean());
    assert_eq!(*plugin.log.lock().unwrap(), ["dynamic", "setup"]);
    assert_eq!(runtime.resource_snapshot().effects.current, 0);
    assert_eq!(runtime.resource_snapshot().effect_transactions.current, 0);
    // Append holds the record. Dynamic begin visits the registry and Fiber.
    assert_eq!((*setup, active), (1, 2));
    assert_eq!(
        (
            *loading,
            registration[rsi_counters::Category::Locking as usize]
        ),
        (3, 2),
        "one owner and one removal guard, plus one setup append while loading"
    );
    assert_eq!(retired, 0, "dropping an already disposed registration");
    assert_eq!(
        registration[rsi_counters::Category::Budgets as usize],
        5,
        "one label and four reservations"
    );
    assert_eq!(runtime.resource_snapshot().listeners.current, 0);
    assert_eq!(
        *listener, 3,
        "one setup append and the registry/Fiber publication pair"
    );
}
