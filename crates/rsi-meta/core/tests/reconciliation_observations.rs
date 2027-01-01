#![cfg(feature = "parity-counters")]

use async_trait::async_trait;
use rsi_counters::Category;
use rsi_meta::{
    ActivationPlan, Context, FiberState, MetaError, PluginFactory, PreparedActivation, Result,
    Runtime,
};
use serde_json::Value;
use std::sync::{Arc, OnceLock};

#[path = "support/resolver.rs"]
mod resolver;

#[derive(Debug, Default)]
struct Empty(OnceLock<Context>);

#[async_trait]
impl PluginFactory for Empty {
    fn prepare(&self, config: &Value) -> Result<PreparedActivation> {
        let mut prepared = PreparedActivation::unchanged();
        if let Some(keys) = config.as_array() {
            for key in keys {
                prepared = prepared.requiring(rsi_meta::Requirement::new(
                    key.as_str().unwrap(),
                    "contract",
                    rsi_meta::ContractVersion(1),
                ));
            }
        }
        Ok(prepared)
    }

    async fn activate(&self, plan: ActivationPlan) -> Result<()> {
        if plan.config().as_bool() == Some(true) {
            tokio::task::yield_now().await;
        }
        self.0.get_or_init(|| plan.context().clone());
        Ok(())
    }
}

async fn observe_missing_requirements(
    entries: usize,
    bytes: usize,
    retained: usize,
    attempts: u64,
) {
    let mut limits = rsi_meta::RuntimeLimits::default();
    limits.payloads.maximum_diagnostic_entries = entries;
    limits.payloads.maximum_diagnostic_bytes = bytes;
    let runtime = Runtime::new(limits).unwrap();
    let notify = Arc::new(tokio::sync::Notify::new());
    let factory = || resolver::resolved(Arc::new(Empty::default()));
    let config = || serde_json::json!(["one", "two", "x"]);
    rsi_counters::snapshot(true);
    let prepared = runtime
        .prepare(factory(), config())
        .unwrap()
        .notify_on_change(&notify);
    let preparing = rsi_counters::snapshot(true);
    assert_eq!(preparing[Category::Serialization as usize], 0);
    assert_eq!(preparing[Category::Counting as usize], 0);
    let waiting = runtime.root().apply_prepared(prepared).await.unwrap();
    let counts = rsi_counters::snapshot(true);
    assert_eq!(
        counts[Category::Locking as usize],
        2,
        "one registry and one composition order guard"
    );
    assert_eq!(
        counts[Category::Budgets as usize],
        2 + attempts,
        "depth, position and each attempted diagnostic admission"
    );
    let resources = runtime.resource_snapshot();
    assert_eq!(resources.scheduler_workers.high_watermark, 0);
    assert_eq!(resources.reconciliations.high_watermark, 0);
    assert!(futures_util::poll!(std::pin::pin!(notify.notified())).is_ready());
    assert!(matches!(
        &waiting.subscribe().borrow().state,
        FiberState::Pending(report)
            if report.total_reasons == 3
                && report.reasons.len() == retained
                && report.truncated == (retained < 3)
    ));
    rsi_counters::snapshot(true);
    let direct = runtime.root().apply(factory(), config()).await.unwrap();
    let combined = rsi_counters::snapshot(true);
    let verification = Category::Verification as usize;
    assert_eq!(
        preparing[verification] + counts[verification],
        combined[verification] + 1,
        "only a separately supplied proof needs an issuing Runtime check"
    );
    assert_eq!(direct.snapshot().state, waiting.snapshot().state);
    assert!(direct.dispose().await.is_clean());
    assert!(waiting.dispose().await.is_clean());
    assert!(runtime.shutdown().await.is_clean());
}

#[tokio::test]
async fn apply_and_replacement_share_admission_guards_and_consume_completed_tickets_without_locking()
 {
    const COUNT: u64 = 16;
    observe_missing_requirements(1, 7, 1, 2).await;
    observe_missing_requirements(3, 3, 1, 2).await;
    observe_missing_requirements(3, 7, 3, 3).await;
    let runtime = Runtime::default();
    let root = runtime.root();
    let locks = observe_first_worker(&runtime).await;
    let prepared = runtime
        .prepare(resolver::resolved(Arc::new(Empty::default())), Value::Null)
        .unwrap();
    rsi_counters::snapshot(true);
    let fresh = root.apply_prepared(prepared).await.unwrap();
    let counts = rsi_counters::snapshot(true);
    let fresh_locks = counts[Category::Locking as usize];
    let initial = fresh.snapshot();
    let mut changes = fresh.subscribe();
    assert_eq!(initial.state, FiberState::Active);
    assert_eq!(*changes.borrow_and_update(), initial);
    rsi_counters::snapshot(true);
    let replacement = fresh.reconfigure(Value::Null).await.unwrap();
    let replacement_locks = rsi_counters::snapshot(true)[rsi_counters::Category::Locking as usize];
    assert_eq!(replacement.state, FiberState::Active);
    assert_eq!(replacement, fresh.snapshot());
    assert_ne!(replacement.generation, initial.generation);
    assert_eq!(*changes.borrow_and_update(), replacement);
    assert!(fresh.dispose().await.is_clean());
    let disposed = fresh.snapshot();
    assert_eq!(disposed.state, FiberState::Disposed);
    assert_eq!(*changes.borrow(), disposed);
    assert_eq!(*fresh.subscribe().borrow(), disposed);
    let prepared = runtime
        .prepare(
            resolver::resolved(Arc::new(Empty::default())),
            Value::Bool(true),
        )
        .unwrap();
    rsi_counters::snapshot(true);
    let deferred = root.apply_prepared(prepared).await.unwrap();
    let pending = rsi_counters::snapshot(true);
    assert_eq!(
        pending[Category::Budgets as usize],
        counts[Category::Budgets as usize] + 1,
        "only a pending activation needs to reacquire its slot"
    );
    assert_eq!(
        pending[Category::Locking as usize],
        fresh_locks,
        "yielding without queued work must not revisit the registry"
    );
    assert!(deferred.dispose().await.is_clean());
    let (root_admission, child_admission) = apply_child(&runtime).await;
    let batch = (0..COUNT)
        .map(|_| {
            let prepared = runtime
                .prepare(resolver::resolved(Arc::new(Empty::default())), Value::Null)
                .unwrap();
            root.apply_prepared(prepared)
        })
        .collect::<Vec<_>>();
    rsi_counters::snapshot(true);
    let siblings = futures_util::future::try_join_all(batch).await.unwrap();
    let batch = rsi_counters::snapshot(true);
    let batch_locks = batch[Category::Locking as usize];
    assert_eq!(
        batch[Category::Budgets as usize],
        COUNT * counts[Category::Budgets as usize],
        "dispatching a worker needs no separate admission"
    );
    assert!(
        siblings
            .iter()
            .all(|fiber| fiber.snapshot().state == FiberState::Active)
    );
    assert!(
        batch_locks < COUNT * fresh_locks,
        "{COUNT} ready applications took {batch_locks} locks, one took {fresh_locks}"
    );
    assert!(runtime.shutdown().await.is_clean());
    assert_eq!(runtime.resource_snapshot().fibers.current, 0);
    assert_eq!(runtime.resource_snapshot().scheduler_workers.current, 0);
    assert_eq!(locks, 0);
    assert_eq!(
        child_admission, root_admission,
        "the parent guard replaces the root allocation guard"
    );
    assert!(
        replacement_locks <= 16,
        "replacement took {replacement_locks} locks, initial application {fresh_locks}"
    );
    assert!(
        fresh_locks <= 8,
        "initial application took {fresh_locks} locks"
    );
}

async fn observe_first_worker(runtime: &Runtime) -> u64 {
    let root = runtime.root();
    let prepared = runtime
        .prepare(resolver::resolved(Arc::new(Empty::default())), Value::Null)
        .unwrap();
    let mut changes = runtime.subscribe();
    let mut apply = std::pin::pin!(root.apply_prepared(prepared));
    let initial = runtime.resource_snapshot().scheduler_workers;
    assert_eq!((initial.current, initial.high_watermark), (0, 0));
    assert!(futures_util::poll!(&mut apply).is_pending());
    let worker = runtime.resource_snapshot().scheduler_workers;
    assert_eq!((worker.current, worker.high_watermark), (1, 1));
    assert_eq!(worker.limit, 1);
    assert_eq!(worker.rejected, 0);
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
    let retired = runtime.resource_snapshot().scheduler_workers;
    assert_eq!((retired.current, retired.high_watermark), (0, 1));
    assert_eq!(fiber.snapshot().state, FiberState::Active);
    assert!(fiber.dispose().await.is_clean());
    locks
}

async fn apply_child(runtime: &Runtime) -> (u64, u64) {
    let root = runtime.root();
    let parent = Arc::new(Empty::default());
    let prepared = runtime
        .prepare(resolver::resolved(parent.clone()), Value::Null)
        .unwrap();
    let mut apply = std::pin::pin!(root.apply_prepared(prepared));
    rsi_counters::snapshot(true);
    assert!(futures_util::poll!(&mut apply).is_pending());
    let root_locks = rsi_counters::snapshot(true)[rsi_counters::Category::Locking as usize];
    let owner = apply.await.unwrap();

    let context = parent.0.get().unwrap();
    observe_event_order(&root, context).await;
    let old = context.child_position().unwrap();
    rsi_counters::snapshot(true);
    let mut siblings = context
        .bind_child_positions(vec![Some(old.clone()), None, None])
        .unwrap();
    let (first, selected) = siblings.next().unwrap();
    let next = siblings.next().unwrap();
    let last = siblings.next().unwrap();
    let binding = rsi_counters::snapshot(true);
    let rebound = context
        .bind_child_positions(vec![Some(old.clone())])
        .unwrap();
    let reuse = rsi_counters::snapshot(true);
    drop(rebound);
    assert!(root.bind_child_positions(vec![Some(old.clone())]).is_err());
    let rejected = rsi_counters::snapshot(true);
    assert_eq!(first, old);
    assert_ne!(next.0, last.0);
    rsi_counters::snapshot(true);
    context
        .reorder_children(std::slice::from_ref(&old))
        .unwrap();
    let prefix = rsi_counters::snapshot(true);
    assert_eq!(
        prefix[Category::Counting as usize],
        1,
        "one sibling rank count"
    );
    let prepare = || {
        runtime
            .prepare(resolver::resolved(Arc::new(Empty::default())), Value::Null)
            .unwrap()
    };
    let mut apply = std::pin::pin!(selected.apply_prepared(prepare()));
    rsi_counters::snapshot(true);
    assert!(futures_util::poll!(&mut apply).is_pending());
    let child_locks = rsi_counters::snapshot(true)[rsi_counters::Category::Locking as usize];
    let child = apply.await.unwrap();
    assert_eq!(child.snapshot().state, FiberState::Active);
    assert!(owner.dispose().await.is_clean());
    assert_eq!(child.snapshot().state, FiberState::Disposed);
    assert!(matches!(
        selected.apply_prepared(prepare()).await,
        Err(MetaError::StaleContext { .. })
    ));
    rsi_counters::snapshot(true);
    assert!(context.bind_child_positions(vec![None]).is_err());
    let stale = rsi_counters::snapshot(true);
    let resources = runtime.resource_snapshot();
    assert_eq!(resources.preparations.current, 0);
    assert_eq!(resources.fibers.current, 0);
    assert_eq!(
        binding[Category::Locking as usize],
        3,
        "one registry, one parent and one order guard"
    );
    let observed = [binding, reuse, rejected, stale].map(|counts| {
        (
            counts[Category::Verification as usize],
            counts[Category::Budgets as usize],
        )
    });
    assert_eq!(observed, [(2, 2), (2, 1), (1, 1), (1, 1)]);
    (root_locks, child_locks)
}

#[derive(Debug)]
struct Tick;

impl rsi_meta::LocalEvent for Tick {
    const KEY: &'static str = "test.tick";
    type Value = Arc<std::sync::atomic::AtomicUsize>;
    type Error = std::convert::Infallible;
    type Mode = rsi_meta::Emit;
}

impl rsi_meta::EmitEventHandler<Tick> for Tick {
    fn handle(&self, calls: &Arc<std::sync::atomic::AtomicUsize>) {
        calls.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    }
}

async fn observe_event_order(root: &Context, owner: &Context) {
    let listen = || {
        owner
            .on_emit::<Tick, _>(Arc::new(Tick), rsi_meta::LocalEventOptions::default())
            .unwrap()
    };
    let dispatch = |expected| {
        let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        rsi_counters::snapshot(true);
        root.dispatch_local::<Tick>(calls.clone()).unwrap();
        let locks = rsi_counters::snapshot(true)[Category::Locking as usize];
        assert_eq!(calls.load(std::sync::atomic::Ordering::Relaxed), expected);
        locks
    };
    let empty = dispatch(0);
    let first = listen();
    let one = dispatch(1);
    let second = listen();
    let two = dispatch(2);
    let again = dispatch(2);
    assert!(first.dispose().await.is_clean());
    let remaining = dispatch(1);
    assert!(second.dispose().await.is_clean());
    assert_eq!(
        [empty, one, two, again, remaining, dispatch(0)],
        [1, 1, 2, 1, 1, 1],
        "the second dispatch reuses the published order without taking its guard"
    );
}
