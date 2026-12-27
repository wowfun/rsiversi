use rsi_client_preferences::{ClientPreferencesFactory, NAMESPACE, Preferences};
use rsi_meta::{FiberState, PluginFactory, ResolvedFactory, Runtime, UpdateMode};
use rsi_settings_protocol::{SettingsAccessContract, SettingsApply, SettingsError};
use serde_json::{Value, json};
use std::sync::Arc;

async fn setup(value: Value) -> Runtime {
    let runtime = Runtime::default();
    for (id, factory) in [
        (
            "provider",
            Arc::new(rsi_settings_testkit::MemorySettingsProviderFactory::new(
                value,
            )) as Arc<dyn PluginFactory>,
        ),
        ("settings", Arc::new(rsi_settings::SettingsFactory)),
    ] {
        let fiber = runtime
            .root()
            .apply(
                ResolvedFactory::linked(id, "test", UpdateMode::Replayable, factory),
                Value::Null,
            )
            .await
            .unwrap();
        assert_eq!(fiber.snapshot().state, FiberState::Active);
    }
    runtime
}
fn factory() -> ResolvedFactory {
    ResolvedFactory::linked(
        "preferences",
        "test",
        UpdateMode::Replayable,
        Arc::new(ClientPreferencesFactory),
    )
}
#[tokio::test]
async fn ordinary_preferences_validate_persist_and_retire_without_changing_captured_values() {
    let runtime = setup(json!({})).await;
    let access = runtime
        .root()
        .lookup_local::<SettingsAccessContract>()
        .unwrap();
    assert_eq!(
        Preferences::load(access.as_ref()).await.unwrap(),
        Preferences::default()
    );
    let fiber = runtime.root().apply(factory(), Value::Null).await.unwrap();
    let frozen = Preferences::load(access.as_ref()).await.unwrap();
    let before = access.read(NAMESPACE).await.unwrap();
    let smallest = access
        .replace(
            NAMESPACE,
            &before.version(),
            json!({"appearance":{"content_font_size":10}}),
        )
        .await
        .unwrap();
    assert_eq!(smallest.value["appearance"]["content_font_size"], 10);
    access
        .replace(
            NAMESPACE,
            &smallest.version(),
            json!({"display":{"transcript_view":"standard","collapse_timing":"next-input","folded_replies":"final","performance_usage":"compact"},
            "locale":"zh-CN","desktop_tray":true,"coding_tools":false,
                "action_cards_enabled":false,"connectors_enabled":true,"custom_plugin_indexes":true,"link_opening":"new-tab","web":{"submit_key":"mod_enter","busy_submit":"steer"},"appearance":{
                "theme":"dark","content_font_size":22,"code_font_size":16,"terminal_font_size":20,
                "text_font_family":"serif","code_font_family":"monospace","terminal_font_family":"Example Mono"}}),
        )
        .await
        .unwrap();
    assert_eq!(
        frozen.web.submit_key,
        rsi_client_preferences::SubmitKey::Enter
    );
    let next = Preferences::load(access.as_ref()).await.unwrap();
    assert_eq!(
        next.locale,
        Some(rsi_client_preferences::Locale::SimplifiedChinese)
    );
    assert_eq!(
        next.web.submit_key,
        rsi_client_preferences::SubmitKey::ModEnter
    );
    assert!(frozen.display.transcript_view.is_none());
    assert_eq!(
        next.display,
        rsi_client_preferences::DisplayPreferences {
            transcript_view: Some(rsi_client_preferences::TranscriptView::Standard),
            collapse_timing: rsi_client_preferences::CollapseTiming::NextInput,
            folded_replies: rsi_client_preferences::FoldedReplies::Final,
            performance_usage: rsi_client_preferences::PerformanceUsage::Compact,
        }
    );
    assert_eq!(next.desktop_tray, Some(true));
    assert_eq!(next.coding_tools, Some(false));
    assert_eq!(next.action_cards_enabled, Some(false));
    assert_eq!(next.connectors_enabled, Some(true));
    assert_eq!(next.custom_plugin_indexes, Some(true));
    assert_eq!(
        next.link_opening,
        Some(rsi_client_preferences::LinkOpening::NewTab)
    );
    assert_eq!(next.appearance.theme, rsi_client_preferences::Theme::Dark);
    assert_eq!(next.appearance.content_font_size, 22);
    assert_eq!(next.appearance.code_font_size, 16);
    assert_eq!(next.appearance.terminal_font_size, 20);
    assert_eq!(next.appearance.text_font_family, "serif");
    assert_eq!(next.appearance.code_font_family, "monospace");
    assert_eq!(next.appearance.terminal_font_family, "Example Mono");
    assert!(matches!(
        access.clear(NAMESPACE, &before.version()).await,
        Err(SettingsError::Conflict { .. })
    ));
    assert!(fiber.dispose().await.is_clean());
    assert!(matches!(
        access.read(NAMESPACE).await,
        Err(SettingsError::UnknownNamespace(_))
    ));
    assert_eq!(
        Preferences::load(access.as_ref()).await.unwrap(),
        Preferences::default()
    );
    let replacement = runtime.root().apply(factory(), Value::Null).await.unwrap();
    assert_eq!(replacement.snapshot().state, FiberState::Active);
    assert_eq!(Preferences::load(access.as_ref()).await.unwrap(), next);
    assert!(runtime.shutdown().await.is_clean());
}
#[tokio::test]
async fn retired_or_invalid_preferences_leave_the_raw_section_untouched() {
    for sparse in [
        json!({"web":{"enter_submit":true}}),
        json!({"web":{"enter_submit":false},"appearance":{"theme":"dark"}}),
        json!({"web":{"enter_submit":"no"}}),
        json!({"display":{"transcript_view":"expanded"}}),
    ] {
        let runtime = setup(json!({"rsi.client":sparse})).await;
        let failed = runtime.root().apply(factory(), Value::Null).await.unwrap();
        assert!(matches!(failed.snapshot().state, FiberState::Failed(_)));
        let access = runtime
            .root()
            .lookup_local::<SettingsAccessContract>()
            .unwrap();
        assert!(matches!(
            access.read(NAMESPACE).await,
            Err(SettingsError::UnknownNamespace(_))
        ));
        let provider = runtime
            .root()
            .lookup_local::<rsi_settings_protocol::SettingsProviderContract>()
            .unwrap();
        assert_eq!(*provider.load().await.unwrap()[NAMESPACE], sparse);
        assert!(runtime.shutdown().await.is_clean());
    }
}

#[tokio::test]
async fn sparse_choices_keep_unrelated_preferences_and_inherit_defaults() {
    for web in [
        json!({}),
        json!({"submit_key":"mod_enter","busy_submit":"steer"}),
    ] {
        let runtime = setup(
            json!({"rsi.client":{"web":web,"appearance":{"theme":"dark","content_font_size":16}}}),
        )
        .await;
        let owner = runtime.root().apply(factory(), Value::Null).await.unwrap();
        assert_eq!(owner.snapshot().state, FiberState::Active);
        let access = runtime
            .root()
            .lookup_local::<SettingsAccessContract>()
            .unwrap();
        let first = Preferences::load(access.as_ref()).await.unwrap();
        assert_eq!(first.appearance.theme, rsi_client_preferences::Theme::Dark);
        assert_eq!(first.appearance.content_font_size, 16);
        assert_eq!(
            first.web.submit_key,
            if web.get("submit_key").is_some() {
                rsi_client_preferences::SubmitKey::ModEnter
            } else {
                rsi_client_preferences::SubmitKey::Enter
            }
        );
        assert!(owner.dispose().await.is_clean());
        let next = runtime.root().apply(factory(), Value::Null).await.unwrap();
        assert_eq!(next.snapshot().state, FiberState::Active);
        assert_eq!(Preferences::load(access.as_ref()).await.unwrap(), first);
        assert!(runtime.shutdown().await.is_clean());
    }
    let runtime = setup(json!({"rsi.client":{"appearance":{"theme":"light"}}})).await;
    let owner = runtime.root().apply(factory(), Value::Null).await.unwrap();
    assert_eq!(owner.snapshot().state, FiberState::Active);
    let access = runtime
        .root()
        .lookup_local::<SettingsAccessContract>()
        .unwrap();
    let value = Preferences::load(access.as_ref()).await.unwrap();
    assert_eq!(value.web, Preferences::default().web);
    assert_eq!(value.appearance.theme, rsi_client_preferences::Theme::Light);
    assert!(runtime.shutdown().await.is_clean());
}

#[tokio::test]
async fn registering_current_preferences_keeps_inherited_fields_out_of_storage() {
    let sparse = json!({"display":{"collapse_timing":"next-input"},"web":{"busy_submit":"steer"},"appearance":{"theme":"dark"}});
    let runtime = setup(json!({"rsi.client":sparse})).await;
    let owner = runtime.root().apply(factory(), Value::Null).await.unwrap();
    assert_eq!(owner.snapshot().state, FiberState::Active);
    let provider = runtime
        .root()
        .lookup_local::<rsi_settings_protocol::SettingsProviderContract>()
        .unwrap();
    assert_eq!(*provider.load().await.unwrap()[NAMESPACE], sparse);
    assert!(runtime.shutdown().await.is_clean());
}

#[tokio::test]
async fn optional_preferences_start_sparse_and_invalid_edits_leave_the_version_unchanged() {
    let runtime = setup(json!({})).await;
    runtime.root().apply(factory(), Value::Null).await.unwrap();
    let access = runtime
        .root()
        .lookup_local::<SettingsAccessContract>()
        .unwrap();
    let before = access.read(NAMESPACE).await.unwrap();
    for name in [
        "locale",
        "desktop_tray",
        "coding_tools",
        "action_cards_enabled",
        "connectors_enabled",
        "custom_plugin_indexes",
        "link_opening",
    ] {
        assert!(before.value.get(name).is_none());
    }
    let description = access.describe(NAMESPACE).await.unwrap();
    assert_eq!(description.metadata.applies, SettingsApply::Live);
    assert!(description.metadata.description.contains("apply live"));
    let size_schema =
        &description.metadata.schema["properties"]["appearance"]["properties"]["content_font_size"];
    assert_eq!(size_schema["minimum"], 10);
    assert_eq!(size_schema["maximum"], 22);
    for value in [
        json!({"web":{"enter_submit":"yes"}}),
        json!({"web":{"unknown":true}}),
        json!({"display":{"transcript_view":"normal"}}),
        json!({"display":{"collapse_timing":"now"}}),
        json!({"display":{"folded_replies":true}}),
        json!({"display":{"performance_usage":"verbose"}}),
        json!({"other":false}),
        json!({"appearance":{"theme":"automatic"}}),
        json!({"appearance":{"content_font_size":9}}),
        json!({"appearance":{"content_font_size":23}}),
        json!({"appearance":{"content_font_size":14.5}}),
        json!({"appearance":{"content_font_size":"14"}}),
        json!({"appearance":{"code_font_size":17}}),
        json!({"appearance":{"terminal_font_size":9}}),
        json!({"appearance":{"text_font_family":["serif"]}}),
        json!({"locale":"unavailable"}),
        json!({"desktop_tray":"yes"}),
        json!({"coding_tools":42}),
        json!({"action_cards_enabled":"on"}),
        json!({"connectors_enabled":"on"}),
        json!({"custom_plugin_indexes":1}),
        json!({"link_opening":"javascript:"}),
        json!({"tui":{"enter_submit":true}}),
    ] {
        assert!(matches!(
            access.replace(NAMESPACE, &before.version(), value).await,
            Err(SettingsError::InvalidInput(_))
        ));
        assert_eq!(access.read(NAMESPACE).await.unwrap(), before);
    }
    assert!(runtime.shutdown().await.is_clean());
}
