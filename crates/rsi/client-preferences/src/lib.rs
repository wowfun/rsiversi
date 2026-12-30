//! Live presentation and input preferences registered through ordinary Settings.
#![forbid(unsafe_code)]
#![warn(missing_docs)]
#![allow(clippy::missing_errors_doc)]

use async_trait::async_trait;
use rsi_meta::{ActivationPlan, ConfigValue, MetaError, PluginFactory, PreparedActivation};
use rsi_settings_protocol::{
    SettingsAccess, SettingsContract, SettingsError, SettingsSpec, ValidateWith,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::sync::Arc;

/// Registered Settings namespace, shared by native and remote clients.
pub const NAMESPACE: &str = "rsi.client";
const MIN_FONT_SIZE: u8 = 10;
const MAX_CONTENT_FONT_SIZE: u8 = 22;
const MAX_CODE_FONT_SIZE: u8 = 16;
const MAX_TERMINAL_FONT_SIZE: u8 = 20;

/// One composer's input preference, independent of interaction-form keys.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Composer {
    /// Keyboard gesture choosing the primary action.
    pub submit_key: SubmitKey,
    /// Preferred delivery while a Turn is active.
    pub busy_submit: BusySubmit,
}
/// Primary submission key preference.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SubmitKey {
    /// Plain Enter sends; modified Enter selects the alternate busy action.
    #[default]
    Enter,
    /// Modified Enter sends; plain Enter inserts a newline.
    ModEnter,
}
/// Primary delivery while a Turn is running.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BusySubmit {
    /// Save for the next Turn.
    #[default]
    Queue,
    /// Enter the next available current step, otherwise queue for a later Turn.
    Steer,
}

/// Work details shared by all windows in one Profile.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DisplayPreferences {
    /// Without an explicit choice each carrier uses its own initial mode.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub transcript_view: Option<TranscriptView>,
    /// When to fold work that has finished.
    pub collapse_timing: CollapseTiming,
    /// Assistant messages that stay visible above folded work.
    pub folded_replies: FoldedReplies,
    /// Level of detail for timing and token counts.
    pub performance_usage: PerformanceUsage,
}

/// Grouping of steps inside a conversation.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TranscriptView {
    /// Group active and settled steps.
    Compact,
    /// Also preview the first line of reasoning.
    Standard,
    /// Show live steps inline.
    Detailed,
    /// Keep every step inline.
    Verbose,
}

/// Point at which a turn takes on the historical layout.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum CollapseTiming {
    /// When the turn settles.
    #[default]
    Completion,
    /// When the next user input arrives.
    NextInput,
}

/// Assistant replies shown outside collapsed steps.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum FoldedReplies {
    /// Keep every reply.
    #[default]
    All,
    /// Only show the last reply.
    Final,
}

/// Presentation of model usage.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PerformanceUsage {
    /// Summary.
    Compact,
    /// Full breakdown.
    #[default]
    Detailed,
}

/// Preferred color scheme; System follows the displaying device.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Theme {
    /// Follow the device's color-scheme preference.
    #[default]
    System,
    /// Use a light surface.
    Light,
    /// Use a dark surface.
    Dark,
}
/// Profile-wide presentation preferences, validated at the Settings boundary.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Appearance<Family = String> {
    /// Preferred color scheme.
    pub theme: Theme,
    /// Conversation text size in CSS pixels.
    pub content_font_size: u8,
    /// Inline code, code blocks, diffs and tool output size in CSS pixels.
    pub code_font_size: u8,
    /// Terminal output size in CSS pixels.
    pub terminal_font_size: u8,
    /// Preferred interface and conversation font families.
    pub text_font_family: Family,
    /// Preferred code font families.
    pub code_font_family: Family,
    /// Preferred terminal font families.
    pub terminal_font_family: Family,
}
impl Default for Appearance {
    fn default() -> Self {
        Self {
            theme: Theme::System,
            content_font_size: 14,
            code_font_size: 11,
            terminal_font_size: 13,
            text_font_family: String::new(),
            code_font_family: String::new(),
            terminal_font_family: String::new(),
        }
    }
}
/// Validated preferences snapshot.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Preferences<Family = String> {
    /// Explicit workbench language. An absent value follows this device.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub locale: Option<Locale>,
    /// Enables a tray entry and window hiding when a native tray host is available.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub desktop_tray: Option<bool>,
    /// Show Chat mode. Absence permits enabling it on first use.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub chat_enabled: Option<bool>,
    /// Show coding views.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub coding_tools: Option<bool>,
    /// Offer interactive proposals in assistant answers.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub action_cards_enabled: Option<bool>,
    /// Show Connectors in the Plugins workspace.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub connectors_enabled: Option<bool>,
    /// Show Discover for operator-selected plugin indexes.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub custom_plugin_indexes: Option<bool>,
    /// Preferred destination for HTTP(S) links in Chat.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub link_opening: Option<LinkOpening>,
    /// Web document composer behavior.
    pub web: Composer,
    /// Chat display choices.
    pub display: DisplayPreferences,
    /// Shared visual presentation.
    pub appearance: Appearance<Family>,
}
/// Where to follow a Web link when the sidebar browser is available.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum LinkOpening {
    /// Open in a fresh, isolated browser tab in the workbench.
    Sidebar,
    /// Open outside the workbench.
    NewTab,
}

/// Language choices shipped by the workbench.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub enum Locale {
    /// English.
    #[serde(rename = "en")]
    English,
    /// Simplified Chinese.
    #[serde(rename = "zh-CN")]
    SimplifiedChinese,
}
impl Default for Preferences {
    fn default() -> Self {
        Self {
            locale: None,
            desktop_tray: None,
            chat_enabled: None,
            coding_tools: None,
            action_cards_enabled: None,
            connectors_enabled: None,
            custom_plugin_indexes: None,
            link_opening: None,
            web: Composer {
                submit_key: SubmitKey::Enter,
                busy_submit: BusySubmit::Queue,
            },
            appearance: Appearance::default(),
            display: DisplayPreferences::default(),
        }
    }
}
impl Preferences {
    /// Reads once; omitted registration uses defaults, while errors remain visible.
    pub async fn load(access: &dyn SettingsAccess) -> rsi_settings_protocol::Result<Self> {
        match access.read(NAMESPACE).await {
            Ok(snapshot) => Self::from_value(&snapshot.value),
            Err(SettingsError::UnknownNamespace(_)) => Ok(Self::default()),
            Err(error) => Err(error),
        }
    }
    /// Validates a complete merged Settings snapshot.
    pub fn from_value(value: &Value) -> rsi_settings_protocol::Result<Self> {
        Self::parse(value)
    }
}
impl<'a, Family: Deserialize<'a>> Preferences<Family> {
    fn parse(value: &'a Value) -> rsi_settings_protocol::Result<Self> {
        let preferences = Self::deserialize(value)
            .map_err(|error| SettingsError::InvalidInput(error.to_string()))?;
        let appearance = &preferences.appearance;
        for (role, size, max) in [
            (
                "Content",
                appearance.content_font_size,
                MAX_CONTENT_FONT_SIZE,
            ),
            ("Code", appearance.code_font_size, MAX_CODE_FONT_SIZE),
            (
                "Terminal",
                appearance.terminal_font_size,
                MAX_TERMINAL_FONT_SIZE,
            ),
        ] {
            if !(MIN_FONT_SIZE..=max).contains(&size) {
                return Err(SettingsError::InvalidInput(format!(
                    "{role} font size must be an integer from {MIN_FONT_SIZE} through {max}"
                )));
            }
        }
        Ok(preferences)
    }
}

/// Ordinary Settings consumer; dropping its lease removes the namespace owner.
#[derive(Clone, Debug, Default)]
pub struct ClientPreferencesFactory;
#[async_trait]
impl PluginFactory for ClientPreferencesFactory {
    fn prepare(&self, config: &ConfigValue) -> rsi_meta::Result<PreparedActivation> {
        if !config.is_null() {
            return Err(MetaError::InvalidInput(
                "Client preferences configuration must be null".into(),
            ));
        }
        Ok(PreparedActivation::unchanged().requiring_local::<SettingsContract>())
    }
    async fn activate(&self, plan: ActivationPlan) -> rsi_meta::Result<()> {
        let composer = json!({"type":"object","properties":{"submit_key":{"type":"string","enum":["enter","mod_enter"]},"busy_submit":{"type":"string","enum":["queue","steer"]}},"required":["submit_key","busy_submit"],"additionalProperties":false});
        let size = |max: u8| json!({"type":"integer","minimum":MIN_FONT_SIZE,"maximum":max});
        let appearance = json!({"type":"object","properties":{
            "theme":{"type":"string","enum":["system","light","dark"]},
            "content_font_size":size(MAX_CONTENT_FONT_SIZE),"code_font_size":size(MAX_CODE_FONT_SIZE),
            "terminal_font_size":size(MAX_TERMINAL_FONT_SIZE),"text_font_family":{"type":"string"},
            "code_font_family":{"type":"string"},"terminal_font_family":{"type":"string"}
        },"required":["theme","content_font_size","code_font_size","terminal_font_size","text_font_family","code_font_family","terminal_font_family"],"additionalProperties":false});
        let display = json!({"type":"object","properties":{
            "transcript_view":{"enum":["compact","standard","detailed","verbose"]},
            "collapse_timing":{"enum":["completion","next-input"]},
            "folded_replies":{"enum":["all","final"]},
            "performance_usage":{"enum":["compact","detailed"]}
        },"required":["collapse_timing","folded_replies","performance_usage"],"additionalProperties":false});
        let registration = plan.local::<SettingsContract>()?.register(SettingsSpec {
            namespace: NAMESPACE.into(),
            defaults: serde_json::to_value(Preferences::default()).expect("closed preferences"),
            base: json!({}),
            metadata: rsi_settings_protocol::SettingsMetadata {
                schema: json!({"type":"object","properties":{
                    "locale":{"enum":[null,"en","zh-CN"]},
                    "desktop_tray":{"type":"boolean"},
                    "chat_enabled":{"type":"boolean"},
                    "coding_tools":{"type":"boolean"},
                    "action_cards_enabled":{"type":"boolean"},
                    "connectors_enabled":{"type":"boolean"},
                    "custom_plugin_indexes":{"type":"boolean"},
                    "link_opening":{"enum":["sidebar","new-tab"]},
                    "web":composer,"appearance":appearance,"display":display
                },"required":["web","appearance","display"],"additionalProperties":false}),
                applies: rsi_settings_protocol::SettingsApply::Live,
                description: "GUI preferences apply live across this Profile. Ctrl/Command+Enter sends in Web. Questions and form fields keep their own keys.".into(),
                sensitive_fields: vec![],
            },
            validator: Arc::new(ValidateWith(|value: &Value| Preferences::<&str>::parse(value).map(|_| ()))),
        }).map_err(|error| MetaError::Activation(error.to_string()))?;
        plan.defer(
            "withdraw client preferences",
            Box::new(move || {
                Box::pin(async move {
                    drop(registration);
                    Ok(())
                })
            }),
        )
    }
}
