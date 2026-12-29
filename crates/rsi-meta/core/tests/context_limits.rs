use async_trait::async_trait;
use rsi_meta::{
    ContractVersion, InvocationContext, IsolationId, LocalIsolationId, MetaError, PayloadLimits,
    ProviderChannel, Result, Runtime, RuntimeLimits, ServiceEndpoint,
};
use std::any::TypeId;
use std::sync::Arc;

#[derive(Debug)]
struct NoopEndpoint;

#[async_trait]
impl ServiceEndpoint for NoopEndpoint {
    async fn serve(&self, _: InvocationContext, _: ProviderChannel<'_>) -> Result<()> {
        Ok(())
    }
}

#[test]
fn context_byte_budget_includes_retained_service_isolation_keys() {
    let executor = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let _entered = executor.enter();
    let runtime = Runtime::new(RuntimeLimits {
        payloads: PayloadLimits {
            maximum_context_bytes: 10,
            ..PayloadLimits::default()
        },
        ..RuntimeLimits::default()
    })
    .unwrap();

    assert!(matches!(
        runtime.root().isolate("abc", IsolationId(1)),
        Err(MetaError::PayloadTooLarge { maximum: 10 })
    ));
}

#[test]
fn service_apis_validate_identifiers_before_resolving_context_ownership() {
    let executor = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let _entered = executor.enter();
    let runtime = Runtime::new(RuntimeLimits {
        payloads: PayloadLimits {
            maximum_identifier_bytes: 3,
            ..PayloadLimits::default()
        },
        ..RuntimeLimits::default()
    })
    .unwrap();
    let root = runtime.root();

    assert!(matches!(
        root.service("long"),
        Err(MetaError::InvalidInput(_))
    ));
    assert!(matches!(
        root.provide("long", "id", ContractVersion(1), Arc::new(NoopEndpoint)),
        Err(MetaError::InvalidInput(_))
    ));
    assert!(matches!(
        root.provide("svc", "long", ContractVersion(1), Arc::new(NoopEndpoint)),
        Err(MetaError::InvalidInput(_))
    ));
    assert!(matches!(
        root.clone()
            .isolate_local_type(TypeId::of::<NoopEndpoint>(), "long", LocalIsolationId(1)),
        Err(MetaError::InvalidInput(_))
    ));
    assert!(matches!(
        root.isolate_event_type(TypeId::of::<NoopEndpoint>(), "long", LocalIsolationId(1)),
        Err(MetaError::InvalidInput(_))
    ));
}

#[tokio::test]
async fn completed_shutdown_rejects_context_structural_mutations_before_validation() {
    struct LongName;
    impl rsi_meta::LocalContract for LongName {
        const KEY: &'static str = "local";
        type Service = ();
    }
    impl rsi_meta::LocalEvent for LongName {
        const KEY: &'static str = "event";
        type Value = ();
        type Error = std::convert::Infallible;
        type Mode = rsi_meta::Emit;
    }

    let runtime = Runtime::new(RuntimeLimits {
        payloads: PayloadLimits {
            maximum_identifier_bytes: 4,
            ..Default::default()
        },
        ..Default::default()
    })
    .unwrap();
    let root = runtime.root();
    assert!(matches!(
        root.clone().isolate_local_fresh::<LongName>(),
        Err(MetaError::InvalidInput(_))
    ));
    assert!(matches!(
        root.clone().isolate_event_fresh::<LongName>(),
        Err(MetaError::InvalidInput(_))
    ));
    let contracts = std::collections::BTreeMap::from([("local", TypeId::of::<LongName>())]);
    let events = std::collections::BTreeMap::new();
    assert!(matches!(
        root.clone().isolate_local_catalog(&contracts, &events),
        Err(MetaError::InvalidInput(_))
    ));
    assert!(runtime.shutdown().await.is_complete());
    let resources = runtime.resource_snapshot();
    let revision = runtime.snapshot().revision;
    assert!(matches!(
        root.clone().isolate_local_catalog(&contracts, &events),
        Err(MetaError::RuntimeShuttingDown)
    ));
    let oversized_key = "portable";
    assert!(matches!(
        root.clone().isolate_local::<LongName>(LocalIsolationId(1)),
        Err(MetaError::RuntimeShuttingDown)
    ));
    assert!(matches!(
        root.clone().isolate_event_fresh::<LongName>(),
        Err(MetaError::RuntimeShuttingDown)
    ));

    assert!(matches!(
        root.clone().isolate("echo", IsolationId(1)),
        Err(MetaError::RuntimeShuttingDown)
    ));
    assert!(matches!(
        root.clone().isolate_fresh("echo"),
        Err(MetaError::RuntimeShuttingDown)
    ));
    assert!(matches!(
        root.isolate_fresh(oversized_key),
        Err(MetaError::RuntimeShuttingDown)
    ));
    assert_eq!(runtime.resource_snapshot(), resources);
    assert_eq!(runtime.snapshot().revision, revision);
}

#[tokio::test]
async fn replacing_a_selection_does_not_charge_the_context_again() {
    let runtime = Runtime::new(RuntimeLimits {
        topology: rsi_meta::TopologyLimits {
            maximum_context_entries: 3,
            ..Default::default()
        },
        payloads: PayloadLimits {
            maximum_context_bytes: 27,
            ..Default::default()
        },
        ..Default::default()
    })
    .unwrap();
    let baseline = runtime.resource_snapshot();
    let marker = TypeId::of::<NoopEndpoint>();
    let original = runtime
        .root()
        .isolate("x", IsolationId(1))
        .unwrap()
        .isolate_local_type(marker, "x", LocalIsolationId(2))
        .unwrap();
    let replaced = original
        .clone()
        .isolate("x", IsolationId(4))
        .unwrap()
        .isolate_local_type(marker, "x", LocalIsolationId(5))
        .unwrap();
    for scope in [original, replaced] {
        assert!(matches!(
            scope
                .clone()
                .isolate_event_type(marker, "xx", LocalIsolationId(6)),
            Err(MetaError::PayloadTooLarge { maximum: 27 })
        ));
        let full = scope
            .isolate_event_type(marker, "x", LocalIsolationId(6))
            .unwrap()
            .isolate_event_type(marker, "x", LocalIsolationId(7))
            .unwrap();
        assert!(matches!(
            full.isolate("y", IsolationId(8)),
            Err(MetaError::CapacityExhausted {
                resource: "context entries"
            })
        ));
    }
    assert_eq!(runtime.resource_snapshot(), baseline);
    assert!(runtime.shutdown().await.is_clean());
}

#[tokio::test]
async fn catalog_contracts_and_events_reuse_only_their_own_lanes_capacity() {
    use std::collections::BTreeMap;
    let mut limits = RuntimeLimits::default();
    limits.payloads.maximum_context_bytes = 2 * (1 + size_of::<LocalIsolationId>());
    let runtime = Runtime::new(limits).unwrap();
    let one = BTreeMap::from([("a", TypeId::of::<()>())]);
    let two = BTreeMap::from([("a", TypeId::of::<()>()), ("b", TypeId::of::<u8>())]);
    let parent = runtime
        .root()
        .isolate_local_catalog(&one, &BTreeMap::new())
        .unwrap();
    assert!(matches!(
        parent.clone().isolate_local_catalog(&two, &one),
        Err(MetaError::PayloadTooLarge { .. })
    ));
    let child = parent.clone().isolate_local_catalog(&one, &one).unwrap();
    child.isolate_local_catalog(&one, &one).unwrap();
    parent
        .isolate_local_catalog(&two, &BTreeMap::new())
        .unwrap();
    assert!(runtime.shutdown().await.is_clean());
}
