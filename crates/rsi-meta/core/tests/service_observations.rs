use rsi_meta::{ContractVersion, FactoryIdentity, Message, MetaError, Requirement, Runtime};
use serde_json::Value;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use support::{ContextCaptureFactory, Echo, EndpointFactory, FactorySpec};

#[path = "support/resolver.rs"]
mod resolver;
mod support;

#[tokio::test]
async fn one_call_pins_its_holder_through_the_last_inbox_read() {
    let runtime = Runtime::default();
    let root = runtime.root();
    let version = ContractVersion(1);
    let provider = EndpointFactory::new(
        FactoryIdentity::linked("provider", "1"),
        "echo",
        "test.echo",
        version,
        Arc::new(Echo),
    );
    root.apply(resolver::resolved(Arc::new(provider)), Value::Null)
        .await
        .unwrap();
    let context = Arc::new(Mutex::new(None));
    let factory =
        ContextCaptureFactory {
            spec: FactorySpec::new(FactoryIdentity::linked("caller", "1"))
                .requiring(Requirement::new("echo", "test.echo", version)),
            context: Arc::clone(&context),
        };
    let caller = root
        .apply(resolver::resolved(Arc::new(factory)), Value::Null)
        .await
        .unwrap();
    #[cfg(feature = "parity-counters")]
    {
        let mut locks = [0; 2];
        for (cost, count) in locks.iter_mut().zip([1, 8]) {
            let current = context.lock().unwrap().take().unwrap();
            check_possession_cost(&current);
            let held: Vec<_> = (0..count)
                .map(|_| current.service("echo").unwrap())
                .collect();
            rsi_counters::snapshot(true);
            caller.reconfigure(Value::from(count)).await.unwrap();
            *cost = rsi_counters::snapshot(true)[rsi_counters::Category::Locking as usize];
            assert_eq!(
                runtime.resource_snapshot().capability_entries.current,
                held.len()
            );
            for entry in held {
                assert!(matches!(entry.open(), Err(MetaError::StaleCapability)));
                assert!(matches!(
                    entry.detach().upgrade(),
                    Err(MetaError::StaleCapability)
                ));
            }
        }
        assert_eq!(
            locks[0], locks[1],
            "retirement seals one gate regardless of the number of handles"
        );
    }
    let service = context
        .lock()
        .unwrap()
        .take()
        .unwrap()
        .service("echo")
        .unwrap();
    #[cfg(feature = "parity-counters")]
    rsi_counters::snapshot(true);
    let mut call = service.open().unwrap();
    #[cfg(feature = "parity-counters")]
    let opened = rsi_counters::snapshot(true);
    call.send(Message::new([7])).await.unwrap();
    call.finish();
    assert_eq!(call.recv().await.unwrap().unwrap().as_bytes(), &[7]);
    let old = service.clone().detach();
    let replace = tokio::spawn(async move { caller.reconfigure(Value::Bool(true)).await });
    tokio::time::timeout(Duration::from_secs(2), async {
        while old.upgrade().is_ok() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("caller withdrawal did not revoke the old handle");
    assert!(matches!(service.open(), Err(MetaError::StaleCapability)));
    assert!(!replace.is_finished());
    assert_eq!(runtime.resource_snapshot().service_calls.current, 1);
    assert!(call.recv().await.unwrap().is_none());
    replace.await.unwrap().unwrap();
    assert_eq!(runtime.resource_snapshot().service_calls.current, 0);
    drop((old, service, call));
    assert!(runtime.shutdown().await.is_clean());
    #[cfg(feature = "parity-counters")]
    {
        use rsi_counters::Category;
        assert_eq!(
            opened[Category::Verification as usize],
            2,
            "holder identity and provider"
        );
        assert_eq!(
            opened[Category::Locking as usize],
            3,
            "registry, provider and endpoint; the issuing lease already pins the holder"
        );
    }
}

#[cfg(feature = "parity-counters")]
fn check_possession_cost(context: &rsi_meta::Context) {
    rsi_counters::snapshot(true);
    let temporary = context.service("echo").unwrap();
    let minted = rsi_counters::snapshot(true);
    drop(temporary);
    let released = rsi_counters::snapshot(true);
    assert_eq!(
        minted[rsi_counters::Category::Budgets as usize],
        2,
        "one name admission and one capability entry"
    );
    assert_eq!(
        released[rsi_counters::Category::Locking as usize],
        0,
        "dropping possession releases capacity without a registry"
    );
    assert_eq!(
        minted[rsi_counters::Category::Locking as usize],
        2,
        "only the Runtime and owning generation participate in lookup"
    );
}
