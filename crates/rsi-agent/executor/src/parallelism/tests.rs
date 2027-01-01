use super::*;
use rsi_settings_protocol::{
    Result as SettingsResult, SettingsDocument, SettingsProvider, SettingsProviderContract,
    SettingsSection,
};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

#[derive(Debug, Default)]
struct Storage {
    document: Mutex<SettingsDocument>,
    offline: AtomicBool,
    reads: AtomicUsize,
    writes: AtomicUsize,
}

#[async_trait]
impl SettingsProvider for Storage {
    fn writable(&self) -> bool {
        true
    }

    async fn load(&self) -> SettingsResult<SettingsDocument> {
        self.reads.fetch_add(1, Ordering::SeqCst);
        if self.offline.load(Ordering::SeqCst) {
            return Err(SettingsError::Io("storage offline".into()));
        }
        Ok(self.document.lock().unwrap().clone())
    }

    async fn compare_and_set(
        &self,
        namespace: &str,
        expected: Option<SettingsSection>,
        replacement: Option<SettingsSection>,
    ) -> SettingsResult<()> {
        {
            let mut document = self.document.lock().unwrap();
            assert_eq!(document.get(namespace), expected.as_ref());
            if let Some(replacement) = replacement {
                document.insert(namespace.into(), replacement);
            } else {
                document.remove(namespace);
            }
        }
        self.writes.fetch_add(1, Ordering::SeqCst);
        self.offline.store(true, Ordering::SeqCst);
        Err(SettingsError::OutcomeUnknown("lost acknowledgment".into()))
    }
}

#[derive(Debug)]
struct StoragePlugin(Arc<Storage>);

#[async_trait]
impl PluginFactory for StoragePlugin {
    fn prepare(&self, _: &ConfigValue) -> rsi_meta::Result<PreparedActivation> {
        Ok(PreparedActivation::new(Value::Null))
    }

    async fn activate(&self, plan: ActivationPlan) -> rsi_meta::Result<()> {
        plan.provide_local::<SettingsProviderContract>(self.0.clone())
    }
}

#[tokio::test]
async fn only_multi_call_batches_recover_the_parallel_limit_after_lost_acknowledgment() {
    let runtime = rsi_meta::Runtime::default();
    let ctx = runtime.root();
    let storage = Arc::new(Storage::default());
    for (name, factory) in [
        (
            "test.storage",
            Arc::new(StoragePlugin(storage.clone())) as Arc<dyn PluginFactory>,
        ),
        ("test.settings", Arc::new(rsi_settings::SettingsFactory)),
    ] {
        ctx.apply(
            ResolvedFactory::linked(name, "test", UpdateMode::Replayable, factory),
            Value::Null,
        )
        .await
        .unwrap();
    }
    let limits = Parallelism::attach(&ctx, 2).await.unwrap();
    let scope = ctx
        .lookup_local::<SettingsContract>()
        .unwrap()
        .scope("rsi.agent-loop")
        .unwrap();
    assert_eq!(limits.limit(10).await.unwrap(), 2);
    for (writes, expected) in [(1, 10), (2, 2)] {
        let revision = scope.get().unwrap().revision;
        let saved = if writes == 1 {
            scope
                .replace(revision, json!({"max_parallel_tool_calls":10}))
                .await
        } else {
            scope.clear(revision).await
        };
        assert!(matches!(saved, Err(SettingsError::OutcomeUnknown(_))));
        let reads = storage.reads.load(Ordering::SeqCst);
        assert_eq!(limits.limit(1).await.unwrap(), 1);
        assert_eq!(storage.reads.load(Ordering::SeqCst), reads);
        assert!(limits.limit(10).await.is_err());
        storage.offline.store(false, Ordering::SeqCst);
        assert_eq!(limits.limit(10).await.unwrap(), expected);

        let reads = storage.reads.load(Ordering::SeqCst);
        assert_eq!(limits.limit(10).await.unwrap(), expected);
        assert_eq!(storage.reads.load(Ordering::SeqCst), reads);
        assert_eq!(storage.writes.load(Ordering::SeqCst), writes);
    }
    storage.offline.store(true, Ordering::SeqCst);
    assert_eq!(limits.limit(10).await.unwrap(), 2);
    assert!(runtime.shutdown().await.is_clean());
}
