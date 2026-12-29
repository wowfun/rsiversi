use super::*;
use rsi_settings_protocol::SettingsMetadata;
use std::sync::atomic::{AtomicBool, Ordering};
#[derive(Debug)]
struct Provider(Weak<ServiceState>);
#[async_trait]
impl SettingsProvider for Provider {
    fn writable(&self) -> bool {
        assert!(
            self.0.upgrade().unwrap().inner.try_lock().is_ok(),
            "writability queried under registry lock"
        );
        true
    }
    async fn load(&self) -> Result<SettingsDocument> {
        unreachable!()
    }
    async fn compare_and_set(
        &self,
        _: &str,
        _: Option<SettingsSection>,
        _: Option<SettingsSection>,
    ) -> Result<()> {
        unreachable!()
    }
}
fn service() -> Service {
    let state = Arc::new(ServiceState {
        inner: Mutex::new(ServiceInner {
            raw: SettingsDocument::new(),
            pending: HashMap::new(),
            next_registration: 0,
            namespaces: BTreeMap::new(),
        }),
        write_lock: Arc::new(AsyncMutex::new(())),
    });
    Service {
        provider: Arc::new(Provider(Arc::downgrade(&state))),
        state,
    }
}

#[tokio::test]
async fn describing_an_active_namespace_calls_the_provider_outside_the_registry_lock() {
    let service = service();
    let _registration = service
        .register(fixture_spec("fixture", callback(&service, None, false)))
        .unwrap();
    assert!(service.describe("fixture").await.unwrap().writable);
}

fn fixture_spec(
    name: &str,
    validator: Arc<dyn rsi_settings_protocol::SettingsValidator>,
) -> SettingsSpec {
    SettingsSpec {
        namespace: name.into(),
        defaults: serde_json::json!({}),
        base: serde_json::json!({}),
        metadata: SettingsMetadata {
            schema: serde_json::json!({"type":"object"}),
            applies: rsi_settings_protocol::SettingsApply::Live,
            description: "Registration fixture".into(),
            sensitive_fields: vec![],
        },
        validator,
    }
}
#[derive(Debug)]
struct Validator {
    state: Weak<ServiceState>,
    child: Mutex<Option<SettingsLease>>,
    unlocked: Arc<AtomicBool>,
}
impl rsi_settings_protocol::SettingsValidator for Validator {
    fn validate(&self, _: &Value) -> Result<()> {
        let state = self.state.upgrade().unwrap();
        assert!(
            state.inner.try_lock().is_ok(),
            "registration invokes an external validator under the registry lock"
        );
        Ok(())
    }
}
impl Drop for Validator {
    fn drop(&mut self) {
        let state = self.state.upgrade().unwrap();
        let unlocked = state.inner.try_lock().is_ok();
        self.unlocked.store(unlocked, Ordering::SeqCst);
        if unlocked {
            drop(self.child.get_mut().unwrap().take());
        } else {
            std::mem::forget(self.child.get_mut().unwrap().take());
        }
    }
}
#[test]
fn validator_destruction_can_withdraw_a_child_after_immediate_or_deferred_retirement() {
    for retained_commit in [false, true] {
        let service = service();
        let unlocked = Arc::new(AtomicBool::new(false));
        let spec = |name: &str, child| {
            fixture_spec(
                name,
                Arc::new(Validator {
                    state: Arc::downgrade(&service.state),
                    child: Mutex::new(child),
                    unlocked: unlocked.clone(),
                }),
            )
        };
        let child = service.register(spec("child", None)).unwrap();
        let parent = service.register(spec("parent", Some(child.lease))).unwrap();
        if retained_commit {
            // Stop the executor with an admitted write queued but never polled.
            let executor = tokio::runtime::Builder::new_current_thread()
                .build()
                .unwrap();
            executor.block_on(async {
                let mut write = parent.scope.replace(0, serde_json::json!({"queued":true}));
                assert!(futures_util::poll!(&mut write).is_pending());
                drop(parent.lease);
                assert!(service.state.lock().namespaces["parent"].retiring);
            });
            drop(executor);
            assert!(service.state.lock().pending.is_empty());
        } else {
            drop(parent.lease);
        }
        assert!(unlocked.load(Ordering::SeqCst));
        assert!(service.state.inner.lock().unwrap().namespaces.is_empty());
        assert!(matches!(
            parent.scope.get(),
            Err(SettingsError::StaleRegistration(_))
        ));
    }
}

#[derive(Debug)]
struct CallbackValidator {
    state: Weak<ServiceState>,
    child: Mutex<Option<SettingsLease>>,
    replace_raw: bool,
}
impl rsi_settings_protocol::SettingsValidator for CallbackValidator {
    fn validate(&self, _: &Value) -> Result<()> {
        let state = self.state.upgrade().unwrap();
        assert!(state.inner.try_lock().is_ok());
        drop(self.child.lock().unwrap().take());
        if self.replace_raw {
            state.inner.lock().unwrap().raw.insert(
                "parent".into(),
                serde_json::json!({"concurrent":true}).try_into().unwrap(),
            );
        }
        Ok(())
    }
}
fn callback(
    service: &Service,
    child: Option<SettingsLease>,
    replace_raw: bool,
) -> Arc<CallbackValidator> {
    Arc::new(CallbackValidator {
        state: Arc::downgrade(&service.state),
        child: Mutex::new(child),
        replace_raw,
    })
}
#[test]
fn registration_validator_can_withdraw_a_dependency_and_cannot_publish_a_stale_raw_snapshot() {
    for replace_raw in [false, true] {
        let service = service();
        let child = service
            .register(fixture_spec("child", callback(&service, None, false)))
            .unwrap();
        let result = service.register(fixture_spec(
            "parent",
            callback(&service, Some(child.lease), replace_raw),
        ));
        assert!(
            !service
                .state
                .inner
                .lock()
                .unwrap()
                .namespaces
                .contains_key("child")
        );
        if replace_raw {
            assert!(matches!(result, Err(SettingsError::StaleRegistration(_))));
            assert_eq!(
                service.state.inner.lock().unwrap().raw["parent"],
                serde_json::json!({"concurrent":true}).try_into().unwrap()
            );
        } else {
            assert_eq!(
                *result.unwrap().scope.get().unwrap().value,
                serde_json::json!({})
            );
        }
    }
}
#[tokio::test]
async fn an_exhausted_revision_is_rejected_before_the_durable_provider_or_raw_cache_changes() {
    let service = service();
    let registered = service
        .register(fixture_spec("parent", callback(&service, None, false)))
        .unwrap();
    service
        .state
        .inner
        .lock()
        .unwrap()
        .namespaces
        .get_mut("parent")
        .unwrap()
        .revision = u64::MAX;
    assert!(
        matches!(registered.scope.replace(u64::MAX, serde_json::json!({"new":true})).await,
        Err(SettingsError::InvalidInput(message)) if message.contains("revision exhausted"))
    );
    assert_eq!(registered.scope.get().unwrap().revision, u64::MAX);
    assert!(service.state.inner.lock().unwrap().raw.is_empty());
}
