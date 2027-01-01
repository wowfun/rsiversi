//! The observer snapshot is process-wide.
#![cfg(feature = "parity-counters")]

use rsi_counters::snapshot;
use rsi_meta::{ResolvedFactory, Runtime, UpdateMode};
use rsi_tools::ToolsFactory;
use rsi_tools_protocol::{
    MAXIMUM_TOOL_CATALOGS, ToolCatalogProviderContract, ToolError, ToolInvocation,
};
use std::sync::Arc;

#[tokio::test]
async fn refused_admissions_do_not_start_hashes_or_bypass_catalog_limits() {
    let admit = |text| ToolInvocation::from_json("invoke", "call".into(), "echo".into(), text);
    snapshot(true);
    let parsed = |value| rsi_tools_protocol::validate_json("parsed", &value).unwrap();
    parsed(serde_json::json!({"name":"echo","args":[true, 1.5]}));
    assert_eq!(snapshot(true), [0, 0, 0, 0, 0, 1, 1, 2]);
    parsed(serde_json::json!("line\n"));
    assert_eq!(snapshot(true), [0, 0, 0, 0, 0, 1, 0, 1]);
    parsed(serde_json::json!({}));
    assert_eq!(snapshot(true), [0, 0, 0, 0, 0, 1, 0, 0]);

    assert!(admit("").is_err());
    assert_eq!(snapshot(true), [0, 0, 0, 0, 0, 0, 0, 1]);
    assert!(admit(r#"{"a":1,"a":2}"#).is_err());
    assert_eq!(snapshot(true), [0, 0, 0, 1, 0, 1, 0, 2]);

    let invocation = admit(r#"{"b":1,"a":2}"#).unwrap();
    let [
        _,
        fingerprints,
        hashes,
        json,
        hex,
        verified,
        counted,
        bounded,
    ] = snapshot(true);
    assert_eq!((fingerprints, hashes, json, hex, counted), (1, 1, 2, 1, 0));
    // Hashing reorders keys in the admitted value without another byte check.
    assert_eq!((verified, bounded), (4, 5));
    let (_, identity) = invocation.clone().bind("owner").unwrap();
    assert_eq!(snapshot(true), [0, 0, 0, 0, 0, 1, 0, 1]);
    assert!(invocation.matches(&identity.clone()));
    assert_eq!(snapshot(true), [0, 0, 0, 0, 0, 1, 0, 0]);

    let runtime = Runtime::default();
    let root = runtime.root();
    let factory = ResolvedFactory::linked(
        "tools",
        "test",
        UpdateMode::Replayable,
        Arc::new(ToolsFactory),
    );
    let fiber = root.apply(factory, serde_json::Value::Null).await.unwrap();
    let provider = root.lookup_local::<ToolCatalogProviderContract>().unwrap();
    let mut stages: Vec<_> = (0..MAXIMUM_TOOL_CATALOGS)
        .map(|_| provider.begin_stage().unwrap())
        .collect();
    snapshot(true);
    assert!(matches!(provider.begin_stage(), Err(ToolError::Capacity)));
    assert_eq!(snapshot(true), [1, 0, 0, 0, 0, 0, 0, 1]);
    let catalog = stages.pop().unwrap().seal().unwrap();
    assert!(matches!(provider.begin_stage(), Err(ToolError::Capacity)));
    snapshot(true);
    drop(catalog);
    assert_eq!(snapshot(true), [1, 0, 0, 0, 0, 0, 0, 0]);
    let replacement = provider.begin_stage().unwrap();
    assert!(matches!(provider.begin_stage(), Err(ToolError::Capacity)));
    drop(replacement);
    drop(stages);
    drop(provider);
    assert!(fiber.dispose().await.is_clean());
}
