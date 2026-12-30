use async_trait::async_trait;
use futures_util::FutureExt as _;
use rsi_meta::{
    ActivationPlan, FiberState, LocalContract, PluginFactory, PreparedActivation, Result, Runtime,
};
use serde_json::Value;
use std::sync::{Arc, Mutex};
use tokio::sync::Notify;
use tokio_util::sync::CancellationToken;

#[path = "support/resolver.rs"]
mod resolver;
use resolver::resolved;

#[derive(Debug)]
struct Counter(u64);

struct CounterContract;

impl LocalContract for CounterContract {
    const KEY: &'static str = "test.counter";
    type Service = Counter;
}

#[derive(Debug)]
struct MixedConsumer;

#[async_trait]
impl PluginFactory for MixedConsumer {
    fn prepare(&self, _: &Value) -> Result<PreparedActivation> {
        Ok(PreparedActivation::unchanged()
            .requiring_local::<CounterContract>()
            .requiring(rsi_meta::Requirement::new(
                "p",
                "c",
                rsi_meta::ContractVersion(1),
            )))
    }

    async fn activate(&self, _: ActivationPlan) -> Result<()> {
        unreachable!()
    }
}

#[tokio::test]
async fn local_and_portable_requirements_share_one_capacity_limit() {
    for capacity in [1, 2] {
        let mut limits = rsi_meta::RuntimeLimits::default();
        limits.topology.maximum_requirements_per_fiber = capacity;
        limits.topology.maximum_dependency_edges = capacity;
        let runtime = Runtime::new(limits).unwrap();
        let result = runtime.prepare(resolved(Arc::new(MixedConsumer)), Value::Null);
        if capacity == 1 {
            assert_eq!(
                result.unwrap_err(),
                rsi_meta::MetaError::InvalidInput(
                    "prepared activation has too many requirements".into()
                )
            );
        } else {
            let proof = result.unwrap();
            let held = runtime.resource_snapshot();
            assert_eq!(held.dependency_edges.current, 2);
            let bytes = "test".len()
                + "1".len()
                + "null".len()
                + CounterContract::KEY.len()
                + "p".len()
                + "c".len()
                + size_of::<rsi_meta::ContractVersion>();
            assert_eq!(held.retained_plugin_bytes.current, bytes);
            drop(proof);
        }
        let released = runtime.resource_snapshot();
        assert_eq!(released.dependency_edges.current, 0);
        assert_eq!(released.retained_plugin_bytes.current, 0);
        assert!(runtime.shutdown().await.is_complete());
    }
}

#[tokio::test]
async fn duplicate_local_marker_precedes_a_later_oversized_key() {
    struct Oversized;
    impl LocalContract for Oversized {
        const KEY: &'static str = "test.oversized";
        type Service = ();
    }

    #[derive(Debug)]
    struct Repeated(usize);
    #[async_trait]
    impl PluginFactory for Repeated {
        fn prepare(&self, _: &Value) -> Result<PreparedActivation> {
            let mut prepared = PreparedActivation::unchanged()
                .requiring_local::<CounterContract>()
                .requiring_local::<CounterContract>();
            for _ in 0..self.0 {
                prepared = prepared.requiring_local::<Oversized>();
            }
            Ok(prepared)
        }

        async fn activate(&self, _: ActivationPlan) -> Result<()> {
            unreachable!()
        }
    }

    let mut limits = rsi_meta::RuntimeLimits::default();
    limits.payloads.maximum_identifier_bytes = CounterContract::KEY.len();
    let runtime = Runtime::new(limits).unwrap();
    for tail in [1, 6, 7, 32] {
        let error = runtime
            .prepare(resolved(Arc::new(Repeated(tail))), Value::Null)
            .unwrap_err();
        assert_eq!(
            error,
            rsi_meta::MetaError::InvalidInput(
                "prepared activation requires Local contract test.counter more than once".into()
            )
        );
        let usage = runtime.resource_snapshot();
        assert_eq!(usage.fibers.current, 0);
        assert_eq!(usage.dependency_edges.current, 0);
        assert_eq!(usage.retained_plugin_bytes.current, 0);
    }
    assert!(runtime.shutdown().await.is_clean());
}

#[tokio::test]
async fn pending_attempt_tracks_both_requirement_kinds_until_disposal() {
    use rsi_meta::PendingReason::{MissingLocal, MissingService};

    let runtime = Runtime::default();
    let prepared = runtime
        .prepare(resolved(Arc::new(MixedConsumer)), Value::Null)
        .unwrap();
    let consumer = runtime.root().apply_prepared(prepared).await.unwrap();
    let missing = || match consumer.snapshot().state {
        FiberState::Pending(report) => report.reasons,
        other => panic!("unexpected consumer state {other:?}"),
    };
    assert!(matches!(
        missing().as_slice(),
        [MissingService { .. }, MissingLocal { .. }]
    ));

    let provider = runtime
        .root()
        .apply(
            resolved(Arc::new(Provider {
                service: Arc::new(Counter(1)),
            })),
            Value::Null,
        )
        .await
        .unwrap();
    let mut changes = consumer.subscribe();
    let updated = changes.wait_for(|snapshot| {
        matches!(&snapshot.state, FiberState::Pending(report) if report.total_reasons == 1)
    });
    tokio::time::timeout(std::time::Duration::from_secs(2), updated)
        .await
        .expect("the Local supply wakes the pending consumer")
        .unwrap();
    assert!(matches!(missing().as_slice(), [MissingService { .. }]));
    assert_eq!(runtime.resource_snapshot().dependency_edges.current, 2);

    assert!(provider.dispose().await.is_clean());
    assert!(matches!(
        missing().as_slice(),
        [MissingService { .. }, MissingLocal { .. }]
    ));
    assert!(consumer.dispose().await.is_clean());
    assert_eq!(runtime.resource_snapshot().dependency_edges.current, 0);
    assert!(runtime.shutdown().await.is_complete());
}

#[derive(Debug)]
struct Consumer {
    observed: Arc<Mutex<Option<Arc<Counter>>>>,
}

#[async_trait]
impl PluginFactory for Consumer {
    fn prepare(&self, desired: &Value) -> Result<PreparedActivation> {
        Ok(PreparedActivation::new(desired.clone()).requiring_local::<CounterContract>())
    }

    async fn activate(&self, plan: ActivationPlan) -> Result<()> {
        *self.observed.lock().expect("observation poisoned") =
            Some(plan.local::<CounterContract>()?);
        Ok(())
    }
}

#[derive(Debug)]
struct Provider {
    service: Arc<Counter>,
}

#[derive(Debug)]
struct ShutdownBlockingProvider {
    service: Arc<Counter>,
    cleanup_entered: Arc<Notify>,
    cleanup_release: Arc<Notify>,
}

#[async_trait]
impl PluginFactory for ShutdownBlockingProvider {
    fn prepare(&self, desired: &Value) -> Result<PreparedActivation> {
        Ok(PreparedActivation::new(desired.clone()))
    }

    async fn activate(&self, plan: ActivationPlan) -> Result<()> {
        plan.context()
            .provide_local::<CounterContract>(Arc::clone(&self.service))?;
        let entered = Arc::clone(&self.cleanup_entered);
        let release = Arc::clone(&self.cleanup_release);
        plan.defer(
            "hold Local supply during shutdown admission test",
            Box::new(move || {
                Box::pin(async move {
                    entered.notify_one();
                    release.notified().await;
                    Ok(())
                })
            }),
        )
    }
}

#[async_trait]
impl PluginFactory for Provider {
    fn prepare(&self, desired: &Value) -> Result<PreparedActivation> {
        Ok(PreparedActivation::new(desired.clone()))
    }

    async fn activate(&self, plan: ActivationPlan) -> Result<()> {
        plan.provide_local::<CounterContract>(Arc::clone(&self.service))
    }
}

#[derive(Debug)]
struct OptionalObserver {
    activations: Arc<Mutex<Vec<Option<Arc<Counter>>>>>,
}

#[derive(Debug)]
struct DynamicOwner {
    context: Arc<Mutex<Option<rsi_meta::Context>>>,
}

#[async_trait]
impl PluginFactory for DynamicOwner {
    fn prepare(&self, desired: &Value) -> Result<PreparedActivation> {
        Ok(PreparedActivation::new(desired.clone()))
    }

    async fn activate(&self, plan: ActivationPlan) -> Result<()> {
        *self.context.lock().expect("context capture poisoned") = Some(plan.context().clone());
        Ok(())
    }
}

#[derive(Debug)]
struct RecordingConsumer {
    observed: Arc<Mutex<Vec<Arc<Counter>>>>,
}

#[async_trait]
impl PluginFactory for RecordingConsumer {
    fn prepare(&self, desired: &Value) -> Result<PreparedActivation> {
        Ok(PreparedActivation::new(desired.clone()).requiring_local::<CounterContract>())
    }

    async fn activate(&self, plan: ActivationPlan) -> Result<()> {
        self.observed
            .lock()
            .expect("observation poisoned")
            .push(plan.local::<CounterContract>()?);
        Ok(())
    }
}

#[async_trait]
impl PluginFactory for OptionalObserver {
    fn prepare(&self, desired: &Value) -> Result<PreparedActivation> {
        Ok(PreparedActivation::new(desired.clone()))
    }

    async fn activate(&self, plan: ActivationPlan) -> Result<()> {
        self.activations
            .lock()
            .expect("activation log poisoned")
            .push(plan.context().lookup_local::<CounterContract>());
        Ok(())
    }
}

#[tokio::test]
async fn local_objects_keep_identity_and_only_hard_requirements_form_edges() {
    let runtime = Runtime::default();
    let observed = Arc::new(Mutex::new(None));
    let consumer = runtime
        .root()
        .apply(
            crate::resolved(Arc::new(Consumer {
                observed: Arc::clone(&observed),
            })),
            Value::Null,
        )
        .await
        .unwrap();
    assert!(matches!(consumer.snapshot().state, FiberState::Pending(_)));

    let optional_activations = Arc::new(Mutex::new(Vec::new()));
    let optional = runtime
        .root()
        .apply(
            crate::resolved(Arc::new(OptionalObserver {
                activations: Arc::clone(&optional_activations),
            })),
            Value::Null,
        )
        .await
        .unwrap();
    assert_eq!(optional.snapshot().state, FiberState::Active);
    {
        let optional_log = optional_activations
            .lock()
            .expect("activation log poisoned");
        assert_eq!(optional_log.len(), 1);
        assert!(optional_log[0].is_none());
    }

    let service = Arc::new(Counter(41));
    let provider = runtime
        .root()
        .apply(
            crate::resolved(Arc::new(Provider {
                service: Arc::clone(&service),
            })),
            Value::Null,
        )
        .await
        .unwrap();
    consumer
        .wait_active(&CancellationToken::new())
        .await
        .unwrap();

    let injected = observed
        .lock()
        .expect("observation poisoned")
        .clone()
        .expect("hard local requirement was injected");
    assert!(Arc::ptr_eq(&service, &injected));
    assert_eq!(injected.0, 41);
    assert!(Arc::ptr_eq(
        &service,
        &runtime
            .root()
            .lookup_local::<CounterContract>()
            .expect("active local service is visible")
    ));
    assert_eq!(
        optional_activations
            .lock()
            .expect("activation log poisoned")
            .len(),
        1,
        "optional lookup must not create a reconciliation edge"
    );

    assert!(provider.dispose().await.is_clean());
    assert!(matches!(consumer.snapshot().state, FiberState::Pending(_)));
    assert!(runtime.root().lookup_local::<CounterContract>().is_none());
    assert_eq!(injected.0, 41, "escaped Arc remains an ordinary Rust value");
    assert_eq!(
        optional_activations
            .lock()
            .expect("activation log poisoned")
            .len(),
        1
    );

    assert!(consumer.dispose().await.is_clean());
    assert!(optional.dispose().await.is_clean());
    assert!(runtime.shutdown().await.is_complete());
}

#[tokio::test]
async fn shutdown_withdraws_optional_local_lookup_before_plugin_cleanup() {
    let runtime = Runtime::default();
    let cleanup_entered = Arc::new(Notify::new());
    let cleanup_release = Arc::new(Notify::new());
    runtime
        .root()
        .apply(
            crate::resolved(Arc::new(ShutdownBlockingProvider {
                service: Arc::new(Counter(1)),
                cleanup_entered: Arc::clone(&cleanup_entered),
                cleanup_release: Arc::clone(&cleanup_release),
            })),
            Value::Null,
        )
        .await
        .unwrap();
    assert!(runtime.root().lookup_local::<CounterContract>().is_some());

    let shutdown = tokio::spawn({
        let runtime = runtime.clone();
        async move { runtime.shutdown().await }
    });
    cleanup_entered.notified().await;
    assert!(runtime.snapshot().shutting_down);
    assert!(
        runtime.root().lookup_local::<CounterContract>().is_none(),
        "Local visibility must be withdrawn before plugin cleanup runs"
    );
    cleanup_release.notify_one();
    assert!(shutdown.await.unwrap().is_complete());
}

#[tokio::test]
async fn an_initially_missing_local_dependency_joins_the_fifo_when_published() {
    let mut limits = rsi_meta::RuntimeLimits::default();
    limits.execution.maximum_concurrent_reconciliations = 1;
    let runtime = Runtime::new(limits).unwrap();
    let owner = Arc::new(Mutex::new(None));
    let provider = runtime
        .root()
        .apply(
            resolved(Arc::new(DynamicOwner {
                context: owner.clone(),
            })),
            Value::Null,
        )
        .await
        .unwrap();
    let middle = owner.lock().unwrap().clone().unwrap();
    let private = || {
        middle
            .clone()
            .isolate_local_fresh::<CounterContract>()
            .unwrap()
            .0
    };
    let first = private();
    let last = private();
    first
        .provide_local::<CounterContract>(Arc::new(Counter(1)))
        .unwrap();
    last.provide_local::<CounterContract>(Arc::new(Counter(3)))
        .unwrap();
    let observed = Arc::new(Mutex::new(Vec::new()));
    let prepare = || {
        runtime
            .prepare(
                resolved(Arc::new(RecordingConsumer {
                    observed: observed.clone(),
                })),
                Value::Null,
            )
            .unwrap()
    };
    let waiting = middle.apply_prepared(prepare()).await.unwrap();
    assert!(matches!(waiting.snapshot().state, FiberState::Pending(_)));

    // Queue both ready neighbors around publication without yielding to the worker.
    let mut before = std::pin::pin!(first.apply_prepared(prepare()));
    assert!(futures_util::poll!(&mut before).is_pending());
    middle
        .provide_local::<CounterContract>(Arc::new(Counter(2)))
        .unwrap();
    let mut after = std::pin::pin!(last.apply_prepared(prepare()));
    assert!(futures_util::poll!(&mut after).is_pending());
    assert!(observed.lock().unwrap().is_empty());
    before.await.unwrap();
    after.await.unwrap();
    assert_eq!(waiting.snapshot().state, FiberState::Active);
    assert_eq!(
        observed
            .lock()
            .unwrap()
            .iter()
            .map(|c| c.0)
            .collect::<Vec<_>>(),
        [1, 2, 3]
    );
    assert!(provider.dispose().await.is_clean());
    assert!(runtime.shutdown().await.is_clean());
}

#[tokio::test]
async fn same_generation_reprovide_has_a_fresh_identity_and_replays_hard_consumers() {
    let runtime = Runtime::default();
    let owner_context = Arc::new(Mutex::new(None));
    let owner = runtime
        .root()
        .apply(
            crate::resolved(Arc::new(DynamicOwner {
                context: Arc::clone(&owner_context),
            })),
            Value::Null,
        )
        .await
        .unwrap();
    assert_eq!(owner.snapshot().state, FiberState::Active);

    let observed = Arc::new(Mutex::new(Vec::new()));
    let consumer = runtime
        .root()
        .apply(
            crate::resolved(Arc::new(RecordingConsumer {
                observed: Arc::clone(&observed),
            })),
            Value::Null,
        )
        .await
        .unwrap();
    assert!(matches!(consumer.snapshot().state, FiberState::Pending(_)));

    let context = owner_context
        .lock()
        .expect("context capture poisoned")
        .clone()
        .expect("owner activated");
    let mut changes = runtime.root().subscribe_local::<CounterContract>();
    let first_service = Arc::new(Counter(1));
    let first = context
        .provide_local::<CounterContract>(Arc::clone(&first_service))
        .unwrap();
    consumer
        .wait_active(&CancellationToken::new())
        .await
        .unwrap();
    let first_generation = consumer.snapshot().generation;
    assert!(matches!(changes.changed().now_or_never(), Some(Ok(()))));

    assert!(first.dispose().await.is_clean());
    assert!(matches!(consumer.snapshot().state, FiberState::Pending(_)));
    let second_service = Arc::new(Counter(2));
    let second = context
        .provide_local::<CounterContract>(Arc::clone(&second_service))
        .unwrap();
    consumer
        .wait_active(&CancellationToken::new())
        .await
        .unwrap();

    assert!(matches!(changes.changed().now_or_never(), Some(Ok(()))));
    assert!(changes.changed().now_or_never().is_none());
    assert_ne!(first.id(), second.id());
    assert_ne!(first_generation, consumer.snapshot().generation);
    {
        let log = observed.lock().expect("observation poisoned");
        assert_eq!(log.len(), 2);
        assert!(Arc::ptr_eq(&log[0], &first_service));
        assert!(Arc::ptr_eq(&log[1], &second_service));
    }

    assert!(first.dispose().await.is_clean());
    assert!(changes.changed().now_or_never().is_none());
    assert!(Arc::ptr_eq(
        &second_service,
        &context
            .lookup_local::<CounterContract>()
            .expect("old exact handle cannot withdraw a replacement")
    ));

    assert!(owner.dispose().await.is_clean());
    assert!(matches!(consumer.snapshot().state, FiberState::Pending(_)));
    assert!(consumer.dispose().await.is_clean());
    assert!(runtime.shutdown().await.is_complete());
}

#[tokio::test]
async fn retired_generation_context_cannot_discover_an_active_local_service() {
    let runtime = Runtime::default();
    let service = Arc::new(Counter(7));
    let provider = runtime
        .root()
        .apply(
            crate::resolved(Arc::new(Provider {
                service: Arc::clone(&service),
            })),
            Value::Null,
        )
        .await
        .unwrap();
    let captured = Arc::new(Mutex::new(None));
    let owner = runtime
        .root()
        .apply(
            crate::resolved(Arc::new(DynamicOwner {
                context: Arc::clone(&captured),
            })),
            Value::Null,
        )
        .await
        .unwrap();
    let stale = captured
        .lock()
        .expect("context capture poisoned")
        .clone()
        .expect("owner activated");

    assert!(Arc::ptr_eq(
        &service,
        &stale.lookup_local::<CounterContract>().unwrap()
    ));
    let during_cleanup = stale.clone();
    stale
        .defer(
            "look up during cleanup",
            Box::new(move || {
                Box::pin(async move {
                    assert!(during_cleanup.lookup_local::<CounterContract>().is_none());
                    Ok(())
                })
            }),
        )
        .unwrap();
    assert!(owner.dispose().await.is_clean());
    assert!(runtime.root().lookup_local::<CounterContract>().is_some());
    assert!(stale.lookup_local::<CounterContract>().is_none());

    assert!(provider.dispose().await.is_clean());
    assert!(runtime.shutdown().await.is_complete());
}

#[tokio::test]
async fn local_change_receivers_do_not_retain_the_runtime() {
    let runtime = Runtime::default();
    let mut subscription = runtime.root().subscribe_local::<CounterContract>();
    assert!(runtime.shutdown().await.is_clean());
    drop(runtime);
    assert!(matches!(
        subscription.changed().now_or_never(),
        Some(Err(_))
    ));
}

#[tokio::test]
async fn local_isolation_is_nominal_and_context_scoped() {
    let runtime = Runtime::default();
    let public = runtime.root();
    let (private, isolation) = runtime
        .root()
        .isolate_local_fresh::<CounterContract>()
        .unwrap();
    assert_ne!(isolation, rsi_meta::LocalIsolationId(0));

    let mut other = public.subscribe_local::<CounterContract>();
    let mut early = private.subscribe_local::<CounterContract>();
    let mut slow = private.subscribe_local::<CounterContract>();
    let service = Arc::new(Counter(9));
    let provider = private
        .clone()
        .apply(
            crate::resolved(Arc::new(Provider {
                service: Arc::clone(&service),
            })),
            Value::Null,
        )
        .await
        .unwrap();
    assert_eq!(provider.snapshot().state, FiberState::Active);
    assert!(other.changed().now_or_never().is_none());
    assert!(matches!(early.changed().now_or_never(), Some(Ok(()))));
    drop(early);
    assert!(public.lookup_local::<CounterContract>().is_none());
    assert!(Arc::ptr_eq(
        &service,
        &private.lookup_local::<CounterContract>().unwrap()
    ));

    let public_consumer = public
        .apply(
            crate::resolved(Arc::new(Consumer {
                observed: Arc::new(Mutex::new(None)),
            })),
            Value::Null,
        )
        .await
        .unwrap();
    assert!(matches!(
        public_consumer.snapshot().state,
        FiberState::Pending(_)
    ));

    let private_observed = Arc::new(Mutex::new(None));
    let private_consumer = private
        .apply(
            crate::resolved(Arc::new(Consumer {
                observed: Arc::clone(&private_observed),
            })),
            Value::Null,
        )
        .await
        .unwrap();
    assert_eq!(private_consumer.snapshot().state, FiberState::Active);
    assert!(Arc::ptr_eq(
        &service,
        private_observed
            .lock()
            .expect("observation poisoned")
            .as_ref()
            .unwrap()
    ));

    let mut late = private.subscribe_local::<CounterContract>();
    assert!(provider.dispose().await.is_clean());
    assert!(matches!(late.changed().now_or_never(), Some(Ok(()))));
    assert!(matches!(slow.changed().now_or_never(), Some(Ok(()))));
    assert!(slow.changed().now_or_never().is_none());
    assert!(other.changed().now_or_never().is_none());
    assert!(private_consumer.dispose().await.is_clean());
    assert!(public_consumer.dispose().await.is_clean());
    assert!(runtime.shutdown().await.is_complete());
}

#[tokio::test]
async fn injected_slices_keep_their_nominal_identity_and_declaration_order() {
    struct Slice<const N: usize>;
    impl<const N: usize> LocalContract for Slice<N> {
        const KEY: &'static str = "test.slice";
        type Service = [u8];
    }

    #[derive(Debug, Default)]
    struct Read(Mutex<Option<ActivationPlan>>);
    #[async_trait]
    impl PluginFactory for Read {
        fn prepare(&self, _: &Value) -> Result<PreparedActivation> {
            Ok(PreparedActivation::unchanged()
                .requiring_local::<Slice<2>>()
                .requiring_local::<Slice<1>>())
        }

        async fn activate(&self, plan: ActivationPlan) -> Result<()> {
            *self.0.lock().unwrap() = Some(plan);
            Ok(())
        }
    }

    let runtime = Runtime::default();
    let context = Arc::new(Mutex::new(None));
    let owner = runtime
        .root()
        .apply(
            resolved(Arc::new(DynamicOwner {
                context: Arc::clone(&context),
            })),
            Value::Null,
        )
        .await
        .unwrap();
    let context = context.lock().unwrap().take().unwrap();
    let read = Arc::new(Read::default());
    let value1: Arc<[u8]> = Arc::from([1]);
    let value2: Arc<[u8]> = Arc::from([2, 3]);
    let first = context
        .provide_local::<Slice<1>>(Arc::clone(&value1))
        .unwrap();
    let second = context
        .provide_local::<Slice<2>>(Arc::clone(&value2))
        .unwrap();
    let supply_tokens = || {
        let inspection = runtime
            .inspect(rsi_meta::InspectionRequest::default())
            .unwrap();
        inspection.fibers[0]
            .supplies
            .items
            .iter()
            .map(|row| row.supply_token)
            .collect::<Vec<_>>()
    };
    assert_eq!(supply_tokens(), [first.id().token(), second.id().token()]);
    assert!(first.dispose().await.is_clean());
    let first = context
        .provide_local::<Slice<1>>(Arc::clone(&value1))
        .unwrap();
    assert_eq!(supply_tokens(), [second.id().token(), first.id().token()]);
    let consumer = runtime
        .root()
        .apply(resolved(Arc::clone(&read)), Value::Null)
        .await
        .unwrap();
    assert_eq!(consumer.snapshot().state, FiberState::Active);
    let inspection = runtime
        .inspect(rsi_meta::InspectionRequest::default())
        .unwrap();
    let row = inspection
        .fibers
        .iter()
        .find(|fiber| fiber.id == consumer.id())
        .unwrap();
    let tokens = row
        .dependencies
        .items
        .iter()
        .map(|dep| dep.provider.as_ref().unwrap().supply_token)
        .collect::<Vec<_>>();
    assert_eq!(tokens, [second.id().token(), first.id().token()]);

    let plan = read.0.lock().unwrap().take().unwrap();
    assert!(Arc::ptr_eq(&value1, &plan.local::<Slice<1>>().unwrap()));
    assert!(matches!(
        plan.local::<Slice<3>>(),
        Err(rsi_meta::MetaError::LocalUnavailable { .. })
    ));
    // Keeping the injections cannot extend the generation's setup transaction.
    assert!(plan.provide_local::<Slice<3>>(Arc::from([3])).is_err());
    assert!(runtime.root().lookup_local::<Slice<3>>().is_none());
    let key: &'static str = second.clone().key();
    assert!(second.dispose().await.is_clean());
    assert_eq!(key, Slice::<2>::KEY);
    assert!(Arc::ptr_eq(&value2, &plan.local::<Slice<2>>().unwrap()));
    drop(plan);
    assert!(matches!(consumer.snapshot().state, FiberState::Pending(_)));
    assert!(owner.dispose().await.is_clean());
    assert!(runtime.shutdown().await.is_clean());
}

#[tokio::test]
async fn explicit_withdrawal_contains_a_local_service_destructor_panic() {
    struct FailingService;
    impl LocalContract for FailingService {
        const KEY: &'static str = "test.failing";
        type Service = Self;
    }
    impl Drop for FailingService {
        fn drop(&mut self) {
            panic!("local destructor");
        }
    }

    let runtime = Runtime::default();
    let context = Arc::new(Mutex::new(None));
    let owner = runtime
        .root()
        .apply(
            resolved(Arc::new(DynamicOwner {
                context: Arc::clone(&context),
            })),
            Value::Null,
        )
        .await
        .unwrap();
    let context = context.lock().unwrap().take().unwrap();
    let supply = context
        .provide_local::<FailingService>(Arc::new(FailingService))
        .unwrap();
    let report = supply.dispose().await;
    assert_eq!(report.total_failures(), 1);
    assert_eq!(report.failures()[0].label, "withdraw Local service");
    assert_eq!(report.failures()[0].error, "cleanup panicked");
    assert_eq!(supply.dispose().await, report);
    context
        .provide_local::<CounterContract>(Arc::new(Counter(2)))
        .unwrap();
    assert_eq!(owner.dispose().await, report);
    assert!(runtime.shutdown().await.is_complete());
}

#[tokio::test]
async fn generation_service_is_released_at_its_setup_position() {
    #[derive(Debug)]
    struct Trace(Arc<Mutex<Vec<&'static str>>>);
    impl LocalContract for Trace {
        const KEY: &'static str = "test.trace";
        type Service = Self;
    }
    impl Drop for Trace {
        fn drop(&mut self) {
            self.0.lock().unwrap().push("service");
        }
    }

    #[derive(Debug)]
    struct Install(Arc<Mutex<Vec<&'static str>>>);
    #[async_trait]
    impl PluginFactory for Install {
        fn prepare(&self, _: &Value) -> Result<PreparedActivation> {
            Ok(PreparedActivation::unchanged())
        }

        async fn activate(&self, plan: ActivationPlan) -> Result<()> {
            let register = |name| {
                let log = Arc::clone(&self.0);
                plan.defer(
                    name,
                    Box::new(move || {
                        Box::pin(async move {
                            log.lock().unwrap().push(name);
                            Ok(())
                        })
                    }),
                )
            };
            register("first")?;
            plan.provide_local::<Trace>(Arc::new(Trace(Arc::clone(&self.0))))?;
            register("last")
        }
    }

    let runtime = Runtime::default();
    let trace = Arc::new(Mutex::new(Vec::new()));
    let fiber = runtime
        .root()
        .apply(resolved(Arc::new(Install(Arc::clone(&trace)))), Value::Null)
        .await
        .unwrap();
    assert!(runtime.root().lookup_local::<Trace>().is_some());
    assert!(fiber.dispose().await.is_clean());
    assert!(runtime.root().lookup_local::<Trace>().is_none());
    assert_eq!(*trace.lock().unwrap(), ["last", "service", "first"]);
    assert!(runtime.shutdown().await.is_clean());
}

#[tokio::test]
async fn generation_services_share_one_revision_and_roll_back_only_the_installed_prefix() {
    use rsi_meta::{LocalService, MetaError, RuntimeLimits};

    #[derive(Debug)]
    struct Service<const SLOT: u8>(Arc<Mutex<Vec<u8>>>);
    impl<const SLOT: u8> LocalContract for Service<SLOT> {
        const KEY: &'static str = "test.service";
        type Service = Self;
    }
    impl<const SLOT: u8> Drop for Service<SLOT> {
        fn drop(&mut self) {
            self.0.lock().unwrap().push(SLOT);
        }
    }

    #[derive(Debug)]
    struct Install {
        duplicate: bool,
        trace: Arc<Mutex<Vec<u8>>>,
    }
    #[async_trait]
    impl PluginFactory for Install {
        fn prepare(&self, _: &Value) -> Result<PreparedActivation> {
            Ok(PreparedActivation::unchanged())
        }

        async fn activate(&self, plan: ActivationPlan) -> Result<()> {
            let runtime = plan.context().runtime();
            let mut changes = runtime.subscribe();
            let before = changes.revision();
            let result = plan.provide_locals([
                LocalService::new::<Service<1>>(Arc::new(Service::<1>(self.trace.clone()))),
                LocalService::new::<Service<2>>(Arc::new(Service::<2>(self.trace.clone()))),
                LocalService::new::<Service<3>>(Arc::new(Service::<3>(self.trace.clone()))),
                LocalService::new::<Service<4>>(Arc::new(Service::<4>(self.trace.clone()))),
                if self.duplicate {
                    LocalService::new::<Service<1>>(Arc::new(Service::<1>(self.trace.clone())))
                } else {
                    LocalService::new::<Service<5>>(Arc::new(Service::<5>(self.trace.clone())))
                },
            ]);
            assert_eq!(changes.revision(), before + 1);
            let accepted = if result.is_ok() { 5 } else { 4 };
            assert_eq!(runtime.resource_snapshot().effects.current, accepted);
            assert_eq!(runtime.resource_snapshot().services.current, accepted);
            assert!(plan.context().lookup_local::<Service<2>>().is_some());
            assert!(runtime.root().lookup_local::<Service<2>>().is_none());
            if self.duplicate {
                assert!(matches!(
                    result,
                    Err(MetaError::DuplicateLocalProvider { .. })
                ));
            } else if result.is_err() {
                assert!(matches!(
                    result,
                    Err(MetaError::CapacityExhausted {
                        resource: "effects" | "services"
                    })
                ));
            }
            self.trace.lock().unwrap().push(0);
            result
        }
    }

    for (services, effects, duplicate) in
        [(5, 5, false), (4, 5, false), (5, 4, false), (4, 4, true)]
    {
        let mut limits = RuntimeLimits::default();
        limits.topology.maximum_services = services;
        limits.topology.maximum_effects_per_fiber = effects;
        let runtime = Runtime::new(limits).unwrap();
        let trace = Arc::new(Mutex::new(Vec::new()));
        let mut changes = runtime.root().subscribe_local::<Service<2>>();
        let fiber = runtime
            .root()
            .apply(
                resolved(Arc::new(Install {
                    duplicate,
                    trace: trace.clone(),
                })),
                Value::Null,
            )
            .await
            .unwrap();
        if services == 5 && effects == 5 {
            assert!(matches!(changes.changed().now_or_never(), Some(Ok(()))));
            assert_eq!(fiber.snapshot().state, FiberState::Active);
            assert!(runtime.root().lookup_local::<Service<2>>().is_some());
            assert!(fiber.dispose().await.is_clean());
            assert_eq!(*trace.lock().unwrap(), [0, 5, 4, 3, 2, 1]);
        } else {
            assert!(changes.changed().now_or_never().is_none());
            assert!(matches!(fiber.snapshot().state, FiberState::Failed(_)));
            assert_eq!(
                *trace.lock().unwrap(),
                [if duplicate { 1 } else { 5 }, 0, 4, 3, 2, 1]
            );
        }
        assert!(runtime.root().lookup_local::<Service<2>>().is_none());
        assert_eq!(runtime.resource_snapshot().services.current, 0);
        assert_eq!(runtime.resource_snapshot().effects.current, 0);
        assert!(runtime.shutdown().await.is_clean());
    }
}
