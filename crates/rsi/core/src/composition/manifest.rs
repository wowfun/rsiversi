//! Single compile-time build composition manifest shared by `build.rs` and `rsi`.
//!
//! All edition-dependent composition surfaces—compiled capability flags, shipped
//! Agent presets and visibility, `standard` Host Profile fragments, startup
//! owners, protocol advertisements, and absent-capability diagnostics—derive
//! from this module.

/// Fixed product build edition (`core` default slim vs `full` feature).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum BuildEdition {
    /// Slim default build (`serve`, `tui`, `acp`, `mcp`, `web`, `schedule`, `goal`, `plugin-host`, `program`, `auto-review`, `session-search`).
    Core,
    /// Full build linking all built-in enhancements (`lsp`, `extension-agent`, Linux `browser`/`deploy-check`/`ssh`).
    Full,
}

impl BuildEdition {
    /// Edition compiled into the running binary.
    pub const CURRENT: Self = if cfg!(feature = "full") {
        Self::Full
    } else {
        Self::Core
    };

    /// Stable wire and manifest identifier (`"core"` or `"full"`).
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Core => "core",
            Self::Full => "full",
        }
    }
}

/// Visibility of one shipped Agent preset in the public catalog.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PresetVisibility {
    /// Offered to humans, subject to their visibility preferences.
    Offered,
    /// Offered when Legacy mode is enabled.
    Legacy,
    /// Available by ID, omitted from human mode pickers.
    Hidden,
    /// Embedded in the preset bundle for internal owners (e.g. ACP) without appearing in public listings.
    Private,
}

/// One shipped Agent preset definition compiled into the binary.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ShippedPresetSpec {
    /// Stable preset identifier.
    pub id: &'static str,
    /// Public vs private roster visibility.
    pub visibility: PresetVisibility,
    /// Embedded `agent.profile.toml` bytes.
    pub profile: &'static [u8],
    /// Embedded `preset.toml` metadata bytes.
    pub metadata: &'static [u8],
}

/// How an operator configures an official built-in enhancement in the Host Profile.
#[allow(dead_code)] // Consumed at runtime, not in build.rs.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum EnhancementEditMode {
    /// An installed feature with a live Settings switch.
    LiveSetting {
        /// Settings owner.
        namespace: &'static str,
        /// Enabled switch in the live section.
        field: &'static str,
    },
    /// One primary leaf toggled via `profile-leaves/preview/4` + `commit/4`.
    SingleLeaf {
        /// Standard Host Profile instance ID to prefer when present.
        preferred_leaf: &'static str,
        /// Owning plugin factory ID (fallback when renamed uniquely).
        plugin_id: &'static str,
    },
    /// Multi-leaf or bespoke Host Profile edit guided outside single-leaf toggle.
    MultiStep(MultiStepGuidance),
    /// Configured inside an Agent Preset rather than a Host Profile leaf.
    AgentPreset,
}

/// Closed taxonomy for multi-step guided built-in enhancements (prevents string switches).
#[allow(dead_code)] // Consumed at runtime, not in build.rs.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum MultiStepGuidance {
    /// Linux Session Browser (`session-browser` + `session-browser-ui`).
    BrowserSessionLeaves,
    /// Language Server (`rsi.lsp` + `rsi.lsp.ui`).
    LspLeaves,
}

/// Static declaration for one official built-in enhancement capability.
#[allow(dead_code)] // Consumed at runtime and in catalog projection, not in build.rs.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct EnhancementSpec {
    /// Stable enhancement capability identifier (sorted alphabetically in manifests).
    pub id: &'static str,
    /// Whether this capability's implementation is compiled into the current binary.
    pub compiled: bool,
    /// Whether the current target operating system supports this capability.
    pub platform_supported: bool,
    /// Whether this capability uses Node.js (automatic, direct or shared).
    pub requires_node_runtime: bool,
    /// All plugin factory IDs owned by this capability (for absent-capability diagnostics).
    pub plugin_ids: &'static [&'static str],
    /// Plugin factory IDs whose active instances establish the user-facing feature
    /// (excluding always-on shared infrastructure prerequisites such as `rsi.browser.runtime-pool`).
    pub feature_plugin_ids: &'static [&'static str],
    /// How the enhancements catalog guides or edits this capability.
    pub edit_mode: EnhancementEditMode,
    /// Standard Host Profile fragment owned by this capability, if any.
    pub fragment_id: Option<&'static str>,
    /// Standard Host Profile instance IDs owned by this capability.
    pub instance_ids: &'static [&'static str],
    /// Shipped Agent preset owned by this capability, if any.
    pub preset_id: Option<&'static str>,
    /// Optional companion packaged helper required alongside this capability.
    pub companion_package: Option<&'static str>,
    /// Product wire protocols advertised only when this capability is compiled.
    pub protocol_names: &'static [&'static str],
}

/// Static declaration for one official independently packaged capability.
#[allow(dead_code)] // Consumed at runtime, not in build.rs.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct PackageCapabilitySpec {
    /// Official package identity in `PackageStore`.
    pub id: &'static str,
    /// Whether Host-side support for this package is compiled into the active binary.
    pub compiled: bool,
    /// Whether the current target operating system supports this package.
    pub platform_supported: bool,
}

/// Returns the sorted list of enhancement capability IDs compiled into this binary
/// for the given target OS (`build.rs` passes `CARGO_CFG_TARGET_OS == "linux"`).
pub const fn compiled_capabilities_for(target_linux: bool) -> &'static [&'static str] {
    #[cfg(not(feature = "full"))]
    {
        let _ = target_linux;
        &["auto-review", "program", "session-search"]
    }
    #[cfg(feature = "full")]
    {
        if target_linux {
            &[
                "auto-review",
                "browser",
                "deploy-check",
                "extension-agent",
                "lsp",
                "program",
                "session-search",
                "ssh",
            ]
        } else {
            &[
                "auto-review",
                "extension-agent",
                "lsp",
                "program",
                "session-search",
            ]
        }
    }
}

/// Sorted list of enhancement capability IDs compiled into this binary.
#[allow(dead_code)] // Consumed at runtime, not in build.rs.
pub const COMPILED_CAPABILITIES: &[&str] = compiled_capabilities_for(cfg!(target_os = "linux"));

const fn live_setting(
    id: &'static str,
    namespace: &'static str,
    field: &'static str,
    plugins: &'static [&'static str],
) -> EnhancementSpec {
    EnhancementSpec {
        id,
        compiled: true,
        platform_supported: true,
        requires_node_runtime: false,
        plugin_ids: plugins,
        feature_plugin_ids: plugins,
        edit_mode: EnhancementEditMode::LiveSetting { namespace, field },
        fragment_id: None,
        instance_ids: &[],
        preset_id: None,
        companion_package: None,
        protocol_names: &[],
    }
}

/// Authoritative catalog of official built-in enhancement capabilities.
#[allow(dead_code)] // Consumed at runtime and in catalog projection, not in build.rs.
pub const ENHANCEMENTS: &[EnhancementSpec] = &[
    live_setting(
        "auto-review",
        "rsi.auto-review",
        "enabled",
        &["rsi.agent.auto-review"],
    ),
    EnhancementSpec {
        id: "browser",
        compiled: cfg!(all(feature = "full", target_os = "linux")),
        platform_supported: cfg!(target_os = "linux"),
        requires_node_runtime: false,
        plugin_ids: &[
            "rsi.browser.runtime-pool",
            "rsi.browser.session",
            "rsi.browser.ui",
            "rsi.browser.tools",
        ],
        feature_plugin_ids: &["rsi.browser.session", "rsi.browser.ui"],
        edit_mode: EnhancementEditMode::MultiStep(MultiStepGuidance::BrowserSessionLeaves),
        fragment_id: Some("rsi.standard.session-browser"),
        instance_ids: &[
            "rsi-browser-runtime-pool",
            "session-browser",
            "session-browser-ui",
        ],
        preset_id: None,
        companion_package: None,
        protocol_names: &[],
    },
    EnhancementSpec {
        id: "deploy-check",
        compiled: cfg!(all(feature = "full", target_os = "linux")),
        platform_supported: cfg!(target_os = "linux"),
        requires_node_runtime: false,
        plugin_ids: &["rsi.deploy-check", "rsi.deploy-check.browser.tools"],
        feature_plugin_ids: &["rsi.deploy-check"],
        edit_mode: EnhancementEditMode::SingleLeaf {
            preferred_leaf: "deploy-check",
            plugin_id: "rsi.deploy-check",
        },
        fragment_id: Some("rsi.standard.deploy-check"),
        instance_ids: &["deploy-check"],
        preset_id: Some("deploy-check"),
        companion_package: None,
        protocol_names: &["rsi-deploy-check-api"],
    },
    EnhancementSpec {
        id: "extension-agent",
        compiled: cfg!(feature = "full"),
        platform_supported: true,
        requires_node_runtime: false,
        plugin_ids: &["rsi.extension.agent"],
        feature_plugin_ids: &["rsi.extension.agent"],
        edit_mode: EnhancementEditMode::AgentPreset,
        fragment_id: None,
        instance_ids: &[],
        preset_id: None,
        companion_package: None,
        protocol_names: &["rsi.extension.agent"],
    },
    EnhancementSpec {
        id: "lsp",
        compiled: cfg!(feature = "full"),
        platform_supported: true,
        requires_node_runtime: false,
        plugin_ids: &["rsi.lsp", "rsi.lsp.ui", "rsi.lsp.tools"],
        feature_plugin_ids: &["rsi.lsp", "rsi.lsp.ui"],
        edit_mode: EnhancementEditMode::MultiStep(MultiStepGuidance::LspLeaves),
        fragment_id: None,
        instance_ids: &["language", "language-ui"],
        preset_id: None,
        companion_package: None,
        protocol_names: &[],
    },
    EnhancementSpec {
        id: "program",
        compiled: true,
        platform_supported: true,
        requires_node_runtime: true,
        plugin_ids: &["rsi.agent.program.runtime", "rsi.agent.program.tools"],
        feature_plugin_ids: &["rsi.agent.program.runtime"],
        edit_mode: EnhancementEditMode::SingleLeaf {
            preferred_leaf: "program-runtime",
            plugin_id: "rsi.agent.program.runtime",
        },
        fragment_id: Some("rsi.standard.program"),
        instance_ids: &["program-runtime"],
        preset_id: Some("ptc"),
        companion_package: None,
        protocol_names: &[],
    },
    live_setting(
        "session-search",
        "rsi.history",
        "agent_search_enabled",
        &["rsi.history.tools"],
    ),
    EnhancementSpec {
        id: "ssh",
        compiled: cfg!(all(feature = "full", target_os = "linux")),
        platform_supported: cfg!(target_os = "linux"),
        requires_node_runtime: false,
        plugin_ids: &["rsi.ssh-targets"],
        feature_plugin_ids: &["rsi.ssh-targets"],
        edit_mode: EnhancementEditMode::SingleLeaf {
            preferred_leaf: "rsi.ssh-targets",
            plugin_id: "rsi.ssh-targets",
        },
        fragment_id: Some("rsi.standard.ssh-targets"),
        instance_ids: &["rsi.ssh-targets"],
        preset_id: None,
        companion_package: Some("ssh-helper"),
        protocol_names: &["rsi.ssh.helper"],
    },
];

/// Authoritative catalog of official independently packaged capabilities.
#[allow(dead_code)] // Consumed at runtime, not in build.rs.
pub const PACKAGED_CAPABILITIES: &[PackageCapabilitySpec] = &[
    PackageCapabilitySpec {
        id: "web",
        compiled: true,
        platform_supported: true,
    },
    PackageCapabilitySpec {
        id: "desktop",
        compiled: true,
        platform_supported: true,
    },
    PackageCapabilitySpec {
        id: "ssh-helper",
        compiled: cfg!(all(feature = "full", target_os = "linux")),
        platform_supported: cfg!(target_os = "linux"),
    },
];

/// Required standard startup owners derived from the compiled build edition.
#[allow(dead_code)] // Consumed at runtime, not in build.rs.
pub const STARTUP_OWNERS: &[&str] = &[
    "rsi-agent-store",
    "rsi.service.acp",
    "rsi.service.management",
    "rsi.managed-providers",
    "rsi.profile-leaves",
    "rsi-history",
    "rsi.history.api",
    "rsi.attention",
    "rsi.navigation",
    "rsi.auxiliary-models",
    "rsi.workspace-default",
    "rsi-mcp-api",
    "rsi-workspace-review",
    "rsi.workspace-review.api",
    #[cfg(all(feature = "full", target_os = "linux"))]
    "deploy-check",
];

// Include the complete Standard body in copied presets without reading sibling files.
macro_rules! standard_profile {
    ($linux:expr $(, $extension:literal)?) => {
        if cfg!(feature = "full") && $linux {
            concat!(
                include_str!("../../presets/standard/agent.profile.toml"),
                "\n", include_str!("../../presets/standard/full-linux-extensions.toml"),
                $("\n", include_str!($extension),)?
            ).as_bytes()
        } else {
            concat!(
                include_str!("../../presets/standard/agent.profile.toml"),
                $("\n", include_str!($extension),)?
            ).as_bytes()
        }
    };
}

/// Returns all shipped Agent presets (public and private) for the given target OS.
///
/// `build.rs` passes `CARGO_CFG_TARGET_OS == "linux"` so cross-compiled builds
/// compute the exact same `RSI_SHIPPED_PRESET_REVISION` as runtime.
pub fn shipped_presets_for(target_linux: bool) -> Vec<ShippedPresetSpec> {
    let mut presets = vec![
        ShippedPresetSpec {
            id: "ptc",
            visibility: PresetVisibility::Offered,
            profile: standard_profile!(target_linux, "../../presets/ptc/agent.profile.toml"),
            metadata: include_bytes!("../../presets/ptc/preset.toml"),
        },
        ShippedPresetSpec {
            id: "chat",
            visibility: PresetVisibility::Offered,
            profile: include_bytes!("../../presets/chat/agent.profile.toml"),
            metadata: include_bytes!("../../presets/chat/preset.toml"),
        },
        ShippedPresetSpec {
            id: "standard",
            visibility: PresetVisibility::Legacy,
            profile: standard_profile!(target_linux),
            metadata: include_bytes!("../../presets/standard/preset.toml"),
        },
        ShippedPresetSpec {
            id: "minimal",
            visibility: PresetVisibility::Hidden,
            profile: include_bytes!("../../presets/minimal/agent.profile.toml"),
            metadata: include_bytes!("../../presets/minimal/preset.toml"),
        },
    ];
    #[cfg(feature = "full")]
    if target_linux {
        presets.push(ShippedPresetSpec {
            id: "deploy-check",
            visibility: PresetVisibility::Hidden,
            profile: include_bytes!("../../presets/deploy-check/agent.profile.toml"),
            metadata: include_bytes!("../../presets/deploy-check/preset.toml"),
        });
    }
    presets.push(ShippedPresetSpec {
        id: "acp-internal",
        visibility: PresetVisibility::Private,
        profile: include_bytes!("../../presets/acp-internal/agent.profile.toml"),
        metadata: include_bytes!("../../presets/acp-internal/preset.toml"),
    });
    presets
}

/// Returns all shipped Agent presets compiled into the current target.
#[allow(dead_code)] // Consumed at runtime, not in build.rs.
pub fn shipped_presets() -> &'static [ShippedPresetSpec] {
    static PRESETS: std::sync::LazyLock<Vec<ShippedPresetSpec>> =
        std::sync::LazyLock::new(|| shipped_presets_for(cfg!(target_os = "linux")));
    &PRESETS
}

/// Looks up an official enhancement by its capability ID when it is not compiled.
#[allow(dead_code)] // Consumed at runtime, not in build.rs.
pub fn absent_enhancement_by_id(id: &str) -> Option<&'static EnhancementSpec> {
    ENHANCEMENTS
        .iter()
        .find(|spec| !spec.compiled && spec.id == id)
}

/// Looks up an uncompiled official enhancement owning `plugin_id` (Plugin namespace only).
#[allow(dead_code)] // Consumed at runtime, not in build.rs.
pub fn absent_enhancement_for_plugin(plugin_id: &str) -> Option<&'static EnhancementSpec> {
    ENHANCEMENTS
        .iter()
        .find(|spec| !spec.compiled && spec.plugin_ids.contains(&plugin_id))
}

/// Looks up an uncompiled official enhancement owning standard Host instance `instance_id`
/// (Profile patch-target instance namespace only).
#[allow(dead_code)] // Consumed at runtime, not in build.rs.
pub fn absent_enhancement_for_instance(instance_id: &str) -> Option<&'static EnhancementSpec> {
    ENHANCEMENTS
        .iter()
        .find(|spec| !spec.compiled && spec.instance_ids.contains(&instance_id))
}

/// Looks up an uncompiled official enhancement owning `fragment_id` (Fragment namespace only).
#[allow(dead_code)] // Consumed at runtime, not in build.rs.
pub fn absent_enhancement_for_fragment(fragment_id: &str) -> Option<&'static EnhancementSpec> {
    ENHANCEMENTS
        .iter()
        .find(|spec| !spec.compiled && spec.fragment_id == Some(fragment_id))
}

/// Looks up an uncompiled official enhancement owning `preset_id` (Agent preset namespace only).
#[allow(dead_code)] // Consumed at runtime, not in build.rs.
pub fn absent_enhancement_for_preset(preset_id: &str) -> Option<&'static EnhancementSpec> {
    ENHANCEMENTS
        .iter()
        .find(|spec| !spec.compiled && spec.preset_id == Some(preset_id))
}

/// Looks up an official enhancement that owns `identifier` across strongly-typed
/// namespaced identities (`plugin_ids`, `fragment_id`, `protocol_names`)—avoiding
/// generic instance-name collisions when no namespace context is available.
#[allow(dead_code)] // Consumed at runtime, not in build.rs.
pub fn absent_enhancement_for(identifier: &str) -> Option<&'static EnhancementSpec> {
    ENHANCEMENTS.iter().find(|spec| {
        !spec.compiled
            && (spec.plugin_ids.contains(&identifier)
                || spec.fragment_id == Some(identifier)
                || spec.protocol_names.contains(&identifier))
    })
}

/// Formats a recoverable edition/platform diagnostic when an error message
/// references an uncompiled enhancement identifier inside backticks.
#[allow(dead_code)] // Consumed at runtime, not in build.rs.
pub fn format_absent_capability_hint(detail: &str) -> Option<String> {
    let mut rest = detail;
    while let Some((_, after_open)) = rest.split_once('`') {
        let Some((token, tail)) = after_open.split_once('`') else {
            break;
        };
        if let Some(spec) = absent_enhancement_for(token) {
            return Some(format_spec_absent_hint(spec));
        }
        rest = tail;
    }
    None
}

/// Formats a recoverable edition/platform diagnostic for one specific enhancement.
#[allow(dead_code)] // Consumed at runtime, not in build.rs.
pub fn format_spec_absent_hint(spec: &EnhancementSpec) -> String {
    if spec.platform_supported {
        format!(
            "capability `{}` is not compiled into this `{}` edition; rebuild or upgrade to the `full` edition to enable it",
            spec.id,
            BuildEdition::CURRENT.as_str()
        )
    } else {
        format!(
            "capability `{}` is unsupported on this platform (active edition: `{}`)",
            spec.id,
            BuildEdition::CURRENT.as_str()
        )
    }
}

/// Appends an absent-capability hint to `detail` when it names an uncompiled enhancement.
#[allow(dead_code)] // Consumed at runtime, not in build.rs.
pub fn enrich_absent_capability(detail: String) -> String {
    match format_absent_capability_hint(&detail) {
        Some(hint) if !detail.contains(&hint) => format!("{detail} ({hint})"),
        _ => detail,
    }
}
