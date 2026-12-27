use async_trait::async_trait;
use rsi::{
    AddonScope, ApplicationComposition, StandardAddonBuilder, StandardAddonSet, StandardComposition,
};
use rsi_application::{ApplicationRun, ApplicationRunContract};
use rsi_host::{HostPaths, Profile, ProfileEntry, ProfileProgram};
use rsi_meta::{ActivationPlan, ConfigValue, PluginFactory, PreparedActivation, UpdateMode};
use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex},
};

#[derive(Debug)]
struct Entry {
    catalog: Arc<Mutex<Option<Arc<dyn rsi_application::ProfileCatalogSource>>>>,
}
#[async_trait]
impl PluginFactory for Entry {
    fn prepare(&self, config: &ConfigValue) -> rsi_meta::Result<PreparedActivation> {
        if config["fail"] == true {
            return Err(rsi_meta::MetaError::InvalidConfig(
                "optional fixture".into(),
            ));
        }
        Ok(PreparedActivation::new(config.clone()))
    }
    async fn activate(&self, plan: ActivationPlan) -> rsi_meta::Result<()> {
        plan.context()
            .provide_local::<ApplicationRunContract>(Arc::new(Run {
                context: plan.context().clone(),
                catalog: self.catalog.clone(),
            }))?;
        Ok(())
    }
}
#[derive(Debug)]
struct Run {
    context: rsi_meta::Context,
    catalog: Arc<Mutex<Option<Arc<dyn rsi_application::ProfileCatalogSource>>>>,
}
impl ApplicationRun for Run {
    fn run(
        self: Arc<Self>,
    ) -> futures_util::future::BoxFuture<'static, rsi_application::Result<u8>> {
        Box::pin(async move {
            *self.catalog.lock().unwrap() = self
                .context
                .lookup_local::<rsi_application::ProfileCatalogContract>();
            Ok(37)
        })
    }
}
fn composition(root: &std::path::Path) -> StandardComposition {
    StandardComposition::new(
        HostPaths::new(
            root.join("config"),
            root.join("data"),
            root.join("state"),
            root.join("cache"),
            root.join("tmp"),
        )
        .unwrap(),
        BTreeMap::new(),
        None,
        rsi_app_catalog::metadata(),
    )
}
fn extras(scope: AddonScope, entry: Arc<Entry>) -> StandardAddonSet {
    let mut addon = StandardAddonBuilder::new("fixture.desktop");
    addon
        .register_factory(
            scope,
            "fixture.desktop.entry",
            "1",
            UpdateMode::RestartRequired,
            entry,
        )
        .unwrap();
    StandardAddonSet::new([addon.build().unwrap()]).unwrap()
}

#[tokio::test]
async fn application_extra_runs_without_changing_host_identity() {
    let temp = tempfile::tempdir().unwrap();
    let service = composition(temp.path());
    let profile = rsi::ProfileCatalog::new(service.paths().clone(), rsi_app_catalog::metadata())
        .host(&rsi::HostProfileId::new("standard").unwrap())
        .unwrap();
    let before = service.preview_host(&profile).unwrap().launch_key;
    let catalog = Arc::new(Mutex::new(None));
    let app = ApplicationComposition::new(
        service,
        std::sync::Arc::new(rsi_app_catalog::Catalog::default()),
        extras(
            AddonScope::Application,
            Arc::new(Entry {
                catalog: catalog.clone(),
            }),
        ),
    )
    .unwrap();
    assert_eq!(
        before,
        app.service().preview_host(&profile).unwrap().launch_key
    );
    let program = ProfileProgram::from_profile(Profile::new(vec![
        ProfileEntry::new(
            "optional",
            "fixture.desktop.entry",
            serde_json::json!({"fail":true}),
        ),
        ProfileEntry::new("entry", "fixture.desktop.entry", ConfigValue::Null),
    ]));
    let running = rsi::start_application(app, vec![], program.clone())
        .await
        .unwrap();
    assert_eq!(
        running
            .lookup_local::<ApplicationRunContract>()
            .unwrap()
            .run()
            .await
            .unwrap(),
        37
    );
    let source = catalog.lock().unwrap().clone();
    #[cfg(unix)]
    source
        .expect("native bootstrap publishes the inherited Application catalog")
        .snapshot()
        .unwrap()
        .profile_input(program)
        .unwrap()
        .preflight_linked(&std::collections::BTreeSet::default(), |id, _| {
            id.as_str() == "entry"
        })
        .unwrap();
    #[cfg(not(unix))]
    assert!(
        source.is_none(),
        "direct startup has no native staging catalog"
    );
    assert!(running.shutdown().await.is_clean());
}

#[test]
fn application_extras_reject_other_roles_before_any_state_is_created() {
    let temp = tempfile::tempdir().unwrap();
    for scope in [AddonScope::Service, AddonScope::Agent, AddonScope::Client] {
        let result = ApplicationComposition::new(
            composition(temp.path()),
            std::sync::Arc::new(rsi_app_catalog::Catalog::default()),
            extras(
                scope,
                Arc::new(Entry {
                    catalog: Arc::new(Mutex::new(None)),
                }),
            ),
        );
        assert!(result.is_err(), "accepted {scope:?}");
    }
    assert!(!temp.path().join("state").exists());
    assert!(!temp.path().join("config").exists());
}

#[test]
fn official_factory_reservations_are_exact_without_constructing_them_in_service() {
    use rsi::ApplicationCatalogProvider as _;
    let root = tempfile::tempdir().unwrap();
    let service = composition(root.path());
    let provider = rsi_app_catalog::Catalog::default();
    let catalog = provider.build(&service, vec![]).unwrap();
    let actual: std::collections::BTreeSet<_> = catalog
        .addons
        .descriptions()
        .map(|entry| entry.plugin.to_owned())
        .collect();
    assert_eq!(&actual, provider.metadata().plugins());
    assert!(!root.path().join("state").exists());
    let mismatched = StandardComposition::new(
        service.paths().clone(),
        BTreeMap::new(),
        None,
        rsi::ApplicationCatalogMetadata::default(),
    );
    assert!(
        ApplicationComposition::new(mismatched, Arc::new(provider), StandardAddonSet::default())
            .is_err()
    );
}
