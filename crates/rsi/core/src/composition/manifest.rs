//! Single compile-time build composition manifest shared by `build.rs` and `rsi`.
//!
//! All edition-dependent composition surfaces—compiled capability flags, shipped
//! Agent presets and visibility, `standard` Host Profile fragments, startup
//! owners, protocol advertisements, and absent-capability diagnostics—derive
//! from this module.

/// Fixed product build edition (`core` default slim vs `full` feature).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum BuildEdition {
    /// Slim default build (`serve`, `tui`, `acp`, `mcp`, `web`, `schedule`, `goal`, `plugin-host`).
    Core,
    /// Full build linking all built-in enhancements (`lsp`, `program`, `extension-agent`, Linux `browser`/`deploy-check`/`ssh`).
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
    /// Advertised in public preset listings and selectable by callers.
    Public,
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

/// Static declaration for one official built-in enhancement capability.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct EnhancementSpec {
    /// Stable enhancement capability identifier (sorted alphabetically in manifests).
    pub id: &'static str,
    /// Whether this capability's implementation is compiled into the current binary.
    pub compiled: bool,
    /// Whether the current target operating system supports this capability.
    pub platform_supported: bool,
    /// Whether activating this capability requires an operator-configured `rsi.node.runtime`.
    pub requires_node_runtime: bool,
    /// Plugin factory IDs owned by this capability.
    pub plugin_ids: &'static [&'static str],
    /// Standard Host Profile fragment owned by this capability, if any.
    pub fragment_id: Option<&'static str>,
    /// Standard Host Profile instance IDs owned by this capability.
    pub instance_ids: &'static [&'static str],
    /// Shipped Agent preset owned by this capability, if any.
    pub preset_id: Option<&'static str>,
    /// Product wire protocols advertised only when this capability is compiled.
    pub protocol_names: &'static [&'static str],
}

/// Sorted list of enhancement capability IDs compiled into this binary.
#[allow(dead_code)] // Consumed at runtime, not in build.rs.
#[cfg(not(feature = "full"))]
pub const COMPILED_CAPABILITIES: &[&str] = &[];

/// Sorted list of enhancement capability IDs compiled into this binary.
#[allow(dead_code)] // Consumed at runtime, not in build.rs.
#[cfg(all(feature = "full", target_os = "linux"))]
pub const COMPILED_CAPABILITIES: &[&str] = &[
    "browser",
    "deploy-check",
    "extension-agent",
    "lsp",
    "program",
    "ssh",
];

/// Sorted list of enhancement capability IDs compiled into this binary.
#[allow(dead_code)] // Consumed at runtime, not in build.rs.
#[cfg(all(feature = "full", not(target_os = "linux")))]
pub const COMPILED_CAPABILITIES: &[&str] = &["extension-agent", "lsp", "program"];

/// Authoritative catalog of official built-in enhancement capabilities.
#[allow(dead_code)] // Consumed at runtime and in catalog projection, not in build.rs.
pub const ENHANCEMENTS: &[EnhancementSpec] = &[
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
        fragment_id: Some("rsi.standard.session-browser"),
        instance_ids: &[
            "rsi-browser-runtime-pool",
            "session-browser",
            "session-browser-ui",
        ],
        preset_id: None,
        protocol_names: &[],
    },
    EnhancementSpec {
        id: "deploy-check",
        compiled: cfg!(all(feature = "full", target_os = "linux")),
        platform_supported: cfg!(target_os = "linux"),
        requires_node_runtime: false,
        plugin_ids: &["rsi.deploy-check", "rsi.deploy-check.browser.tools"],
        fragment_id: Some("rsi.standard.deploy-check"),
        instance_ids: &["deploy-check"],
        preset_id: Some("deploy-check"),
        protocol_names: &["rsi-deploy-check-api"],
    },
    EnhancementSpec {
        id: "extension-agent",
        compiled: cfg!(feature = "full"),
        platform_supported: true,
        requires_node_runtime: false,
        plugin_ids: &["rsi.extension.agent"],
        fragment_id: None,
        instance_ids: &[],
        preset_id: None,
        protocol_names: &["rsi.extension.agent"],
    },
    EnhancementSpec {
        id: "lsp",
        compiled: cfg!(feature = "full"),
        platform_supported: true,
        requires_node_runtime: false,
        plugin_ids: &["rsi.lsp", "rsi.lsp.ui", "rsi.lsp.tools"],
        fragment_id: None,
        instance_ids: &["language", "language-ui"],
        preset_id: None,
        protocol_names: &[],
    },
    EnhancementSpec {
        id: "program",
        compiled: cfg!(feature = "full"),
        platform_supported: true,
        requires_node_runtime: true,
        plugin_ids: &["rsi.agent.program.runtime", "rsi.agent.program.tools"],
        fragment_id: Some("rsi.standard.workflow"),
        instance_ids: &["program-runtime"],
        preset_id: Some("workflow"),
        protocol_names: &[],
    },
    EnhancementSpec {
        id: "ssh",
        compiled: cfg!(all(feature = "full", target_os = "linux")),
        platform_supported: cfg!(target_os = "linux"),
        requires_node_runtime: false,
        plugin_ids: &["rsi.ssh-targets"],
        fragment_id: Some("rsi.standard.ssh-targets"),
        instance_ids: &["rsi.ssh-targets"],
        preset_id: None,
        protocol_names: &["rsi.ssh.helper"],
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
    "rsi.workspace-default",
    "rsi-mcp-api",
    "rsi-workspace-review",
    "rsi.workspace-review.api",
    #[cfg(all(feature = "full", target_os = "linux"))]
    "deploy-check",
];

#[cfg(not(feature = "full"))]
const STANDARD_PROFILE_BYTES: &[u8] =
    include_bytes!("../../presets/standard/agent.profile.toml");

#[cfg(feature = "full")]
const STANDARD_PROFILE_BYTES: &[u8] = concat!(
    include_str!("../../presets/standard/agent.profile.toml"),
    "\n",
    include_str!("../../presets/standard/full-extensions.toml"),
)
.as_bytes();

#[cfg(feature = "full")]
const WORKFLOW_PROFILE_BYTES: &[u8] = concat!(
    include_str!("../../presets/standard/agent.profile.toml"),
    "\n",
    include_str!("../../presets/standard/full-extensions.toml"),
    "\n",
    include_str!("../../presets/workflow/enable-program.toml"),
)
.as_bytes();

/// Returns all shipped Agent presets (public and private) for the given target OS.
///
/// `build.rs` passes `CARGO_CFG_TARGET_OS == "linux"` so cross-compiled builds
/// compute the exact same `RSI_SHIPPED_PRESET_REVISION` as runtime.
pub fn shipped_presets_for(target_linux: bool) -> Vec<ShippedPresetSpec> {
    #[allow(unused_mut)]
    let mut presets = vec![
        ShippedPresetSpec {
            id: "standard",
            visibility: PresetVisibility::Public,
            profile: STANDARD_PROFILE_BYTES,
            metadata: include_bytes!("../../presets/standard/preset.toml"),
        },
        ShippedPresetSpec {
            id: "chat",
            visibility: PresetVisibility::Public,
            profile: include_bytes!("../../presets/chat/agent.profile.toml"),
            metadata: include_bytes!("../../presets/chat/preset.toml"),
        },
    ];
    #[cfg(feature = "full")]
    presets.push(ShippedPresetSpec {
        id: "workflow",
        visibility: PresetVisibility::Public,
        profile: WORKFLOW_PROFILE_BYTES,
        metadata: include_bytes!("../../presets/workflow/preset.toml"),
    });
    presets.push(ShippedPresetSpec {
        id: "minimal",
        visibility: PresetVisibility::Public,
        profile: include_bytes!("../../presets/minimal/agent.profile.toml"),
        metadata: include_bytes!("../../presets/minimal/preset.toml"),
    });
    #[cfg(feature = "full")]
    if target_linux {
        presets.push(ShippedPresetSpec {
            id: "deploy-check",
            visibility: PresetVisibility::Public,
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
    #[cfg(not(feature = "full"))]
    let _ = target_linux;
    presets
}

/// Returns all shipped Agent presets compiled into the current target.
#[allow(dead_code)] // Consumed at runtime, not in build.rs.
pub fn shipped_presets() -> Vec<ShippedPresetSpec> {
    shipped_presets_for(cfg!(target_os = "linux"))
}

/// Looks up an official enhancement that owns `identifier` (plugin ID, fragment ID,
/// instance ID, preset ID, or protocol name) when that enhancement is not compiled
/// into the active build.
#[allow(dead_code)] // Consumed at runtime, not in build.rs.
pub fn absent_enhancement_for(identifier: &str) -> Option<&'static EnhancementSpec> {
    ENHANCEMENTS.iter().find(|spec| {
        !spec.compiled
            && (spec.id == identifier
                || spec.plugin_ids.contains(&identifier)
                || spec.fragment_id == Some(identifier)
                || spec.instance_ids.contains(&identifier)
                || spec.preset_id == Some(identifier)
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
    if !spec.platform_supported {
        format!(
            "capability `{}` is unsupported on this platform (active edition: `{}`)",
            spec.id,
            BuildEdition::CURRENT.as_str()
        )
    } else {
        format!(
            "capability `{}` is not compiled into this `{}` edition; rebuild or upgrade to the `full` edition to enable it",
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
