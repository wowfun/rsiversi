//! The process counter is shared, so keep this lifecycle in a separate test binary.
#![cfg(feature = "parity-counters")]

use rsi_host::{HostBuilder, ProfileProgram, WatcherHealth};
use rsi_meta_profile::{ProfileBundle, ProfileLimits};
use std::collections::BTreeMap;

#[tokio::test]
async fn host_and_profile_work_reaches_the_application_counters() {
    let host = HostBuilder::without_paths("worker")
        .execution(rsi_meta::Execution::native(
            tokio::runtime::Handle::current(),
        ))
        .build()
        .unwrap();
    rsi_counters::snapshot(true);
    let identity = host.composition_digest().unwrap();
    let composition = rsi_counters::snapshot(true);
    assert_eq!(identity, host.composition_digest().unwrap());

    let program = ProfileProgram::from_bundle(
        ProfileBundle::new(
            "root.toml",
            BTreeMap::from([("root.toml".into(), b"format = 1".to_vec())]),
            &ProfileLimits::default(),
        )
        .unwrap(),
    );
    rsi_counters::snapshot(true);
    let running = host.start_program(program).await.unwrap();
    assert_eq!(running.profile_status().watcher(), WatcherHealth::Inactive);
    assert!(running.shutdown().await.is_clean());
    let [locks, identities, digests, codecs, _, checks, _, budgets] = rsi_counters::snapshot(true);
    // A Host composition and its Profile source each have a distinct identity.
    assert_eq!((composition[1], composition[2]), (2, 2));
    assert!(locks > 0 && identities > 0 && digests > 0);
    assert!(codecs > 0 && checks > 0 && budgets > 0);
}
