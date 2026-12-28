//! One process owns this preparation measurement and all of its counters.
mod support;

use rsi_meta::{FactoryIdentity, ResolvedFactory, Runtime, UpdateMode};
use serde_json::Value;
use std::sync::Arc;

#[tokio::test]
async fn fixed_size_json_obeys_the_byte_limit_without_a_counting_pass() {
    for (value, bytes) in [
        (Value::Null, 4),
        (Value::Bool(true), 4),
        (Value::Bool(false), 5),
        (Value::String(String::new()), 2),
        (serde_json::json!({}), 2),
        (serde_json::json!([]), 2),
    ] {
        let id = FactoryIdentity::linked("probe", "1");
        let factory = ResolvedFactory::new(
            id.clone(),
            UpdateMode::Replayable,
            Arc::new(support::PassiveFactory::new(id)),
        );
        let mut limits = rsi_meta::RuntimeLimits::default();
        limits.payloads.maximum_json_depth = 1;
        limits.payloads.maximum_json_nodes = 1;
        limits.payloads.maximum_config_bytes = bytes;
        let runtime = Runtime::new(limits.clone()).unwrap();
        #[cfg(feature = "parity-counters")]
        rsi_counters::snapshot(true);
        let prepared = runtime.prepare(factory.clone(), value.clone()).unwrap();
        #[cfg(feature = "parity-counters")]
        {
            let [_, _, _, codecs, _, _, counting, _] = rsi_counters::snapshot(true);
            assert_eq!((codecs, counting), (0, 0));
        }
        // The factory returns a distinct replacement equal to its desired input.
        assert_eq!(
            runtime.resource_snapshot().retained_plugin_bytes.current,
            6 + 2 * bytes
        );
        drop(prepared);
        assert!(runtime.shutdown().await.is_complete());

        limits.payloads.maximum_config_bytes = bytes - 1;
        let runtime = Runtime::new(limits).unwrap();
        assert!(matches!(
            runtime.prepare(factory, value),
            Err(rsi_meta::MetaError::InvalidConfig(_))
        ));
        assert_eq!(runtime.resource_snapshot().retained_plugin_bytes.current, 0);
        assert!(runtime.shutdown().await.is_complete());
    }
}
