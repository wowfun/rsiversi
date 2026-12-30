//! The process counter is shared, so keep this lifecycle in a separate test binary.
#![cfg(feature = "parity-counters")]

use async_trait::async_trait;
use rsi_host::{HostBuilder, Profile, ProfileEntry, ProfileProgram, WatcherHealth};
use rsi_meta::{
    ActivationPlan, ConfigValue, Context, LocalContract, PluginFactory, PreparedActivation,
    UpdateMode,
};
use rsi_meta_profile::{
    IsolationSpec, ProfileBundle, ProfileGroup, ProfileLimits, ProfileNode, ProfileStep,
};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, OnceLock};

#[derive(Debug, Default)]
struct Probe(OnceLock<Context>);

impl LocalContract for Probe {
    const KEY: &'static str = "observations.probe";
    type Service = ();
}

#[async_trait]
impl PluginFactory for Probe {
    fn prepare(&self, _: &ConfigValue) -> rsi_meta::Result<PreparedActivation> {
        Ok(PreparedActivation::unchanged())
    }

    async fn activate(&self, plan: ActivationPlan) -> rsi_meta::Result<()> {
        self.0.set(plan.context().clone()).unwrap();
        Ok(())
    }
}

fn evaluated_serializations(profile: &Profile) -> u64 {
    let compiler = rsi_meta_profile::ProfileCompiler::new(
        rsi_meta_profile::ProfileEnvironment::without_paths("worker", BTreeMap::new()).unwrap(),
        ProfileLimits::default(),
    );
    let candidate = compiler
        .compile(&ProfileProgram::from_profile(profile.clone()))
        .unwrap();
    rsi_counters::snapshot(true);
    candidate.evaluated_digest().unwrap();
    rsi_counters::snapshot(true)[rsi_counters::Category::Serialization as usize]
}

fn check_profile_admission(host: &rsi_host::Host) {
    let environment = rsi_meta_profile::ProfileEnvironment::without_paths(
        "worker",
        BTreeMap::from([("input".to_owned(), serde_json::json!({"nested": [1,2]}))]),
    )
    .unwrap();
    rsi_counters::snapshot(true);
    environment.validate(&ProfileLimits::default()).unwrap();
    let [_, _, _, serialized, _, verified, counted, _] = rsi_counters::snapshot(true);
    assert_eq!((serialized, verified, counted), (0, 1, 0));

    let preflight = |profile| {
        let input = host
            .profile_input(ProfileProgram::from_profile(profile))
            .unwrap();
        rsi_counters::snapshot(true);
        input
            .preflight_linked(&BTreeSet::new(), |_, _| true)
            .unwrap();
        let [_, ids, hashes, serialized, _, _, counted, _] = rsi_counters::snapshot(true);
        (ids, hashes, serialized, counted)
    };
    let fixed = Profile::new([
        ProfileEntry::new("null", "probe", ConfigValue::Null),
        ProfileEntry::new("yes", "probe", true.into()),
        ProfileEntry::new("no", "probe", false.into()),
        ProfileEntry::new("text", "probe", "".into()),
        ProfileEntry::new("list", "probe", serde_json::json!([])),
        ProfileEntry::new("object", "probe", serde_json::json!({})),
    ]);
    assert_eq!(evaluated_serializations(&fixed), 0);
    assert_eq!(preflight(fixed), (0, 0, 0, 0));

    let profile = Profile::new([
        ProfileEntry::new("nested", "probe", serde_json::json!({"one":[1, null]})),
        ProfileEntry::new("fixed", "probe", ConfigValue::Null),
        ProfileEntry::new("escaped", "probe", "界\n\"".into()),
    ]);
    assert_eq!(evaluated_serializations(&profile), 2);
    assert_eq!(preflight(profile.clone()), (0, 0, 0, 0));

    rsi_counters::snapshot(true);
    assert_eq!(host.preview(profile).unwrap().leaves.len(), 3);
    let [_, _, _, serialized, _, _, counted, _] = rsi_counters::snapshot(true);
    assert_eq!((serialized, counted), (2, 0));

    let group_budgets = |isolation| {
        let group = ProfileGroup::new("group", []).isolation(isolation);
        let profile = Profile::program([ProfileStep::Node(ProfileNode::Group(group))]);
        rsi_counters::snapshot(true);
        assert!(host.preview(profile).unwrap().leaves.is_empty());
        rsi_counters::snapshot(true)[rsi_counters::Category::Budgets as usize]
    };
    let empty = group_budgets(IsolationSpec::default());
    let declared = group_budgets(IsolationSpec::new(["key".into()], [], []));
    // Group width, key bytes and the final tree bound.
    assert_eq!(declared, empty + 3);
}

#[tokio::test]
async fn host_and_profile_work_reaches_the_application_counters() {
    let mut builder = HostBuilder::without_paths("worker").execution(rsi_meta::Execution::native(
        tokio::runtime::Handle::current(),
    ));
    let probe = Arc::new(Probe::default());
    builder.register_local_contract::<Probe>().unwrap();
    builder
        .register_linked("probe", "1", UpdateMode::Replayable, probe.clone())
        .unwrap();
    let host = builder.build().unwrap();
    rsi_counters::snapshot(true);
    let identity = host.composition_digest().unwrap();
    let composition = rsi_counters::snapshot(true);
    assert_eq!(identity, host.composition_digest().unwrap());

    check_profile_admission(&host);

    let program = ProfileProgram::from_bundle(
        ProfileBundle::new(
            "root.toml",
            BTreeMap::from([(
                "root.toml".into(),
                br#"format = 1
[[steps]]
kind = "plugin"
id = "probe"
plugin = "probe"
"#
                .to_vec(),
            )]),
            &ProfileLimits::default(),
        )
        .unwrap(),
    );
    rsi_counters::snapshot(true);
    let running = host.start_program(program).await.unwrap();
    let status = running.profile_status();
    let [locks, identities, digests, codecs, _, checks, _, budgets] = rsi_counters::snapshot(true);
    assert_eq!(status.watcher(), WatcherHealth::Inactive);
    assert_eq!(status.observed().len(), 1);

    tokio::task::yield_now().await;
    let changes = running.subscribe_profile();
    let supply = probe
        .0
        .get()
        .unwrap()
        .provide_local::<Probe>(Arc::new(()))
        .unwrap();
    rsi_counters::snapshot(true);
    // Let a background observation run before measuring the explicit read.
    tokio::task::yield_now().await;
    let observed = running.profile_status();
    let reads = rsi_counters::snapshot(true)[rsi_counters::Category::Locking as usize];
    assert!(supply.dispose().await.is_clean());
    assert!(!changes.has_changed().unwrap());
    assert!(running.shutdown().await.is_clean());
    assert_eq!(status, observed);
    assert_eq!(reads, 1, "only the controller should be read");
    // A Host composition and its Profile source each have a distinct identity.
    assert_eq!((composition[1], composition[2]), (2, 2));
    assert!(locks > 0 && identities > 0 && digests > 0);
    assert!(codecs > 0 && checks > 0 && budgets > 0);
}
