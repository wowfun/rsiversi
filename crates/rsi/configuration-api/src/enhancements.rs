//! Read-only official enhancements catalog aggregating Host availability,
//! owner-fenced package selection/leased generations, write-path readiness, and
//! live runtime state.

use super::{
    ApiError, OperationAccess, OperationClass, OperationEffect, OperationId, OperationSpec,
    RequestEncoding, Result,
};
use crate::leaf::Target;
use rsi_api_protocol::HostEpoch;
use serde::{Deserialize, Serialize};

/// Maximum catalog items returned by `enhancements/catalog/1`.
pub const MAXIMUM_ITEMS: usize = 64;
/// Maximum opaque blocking reason codes per catalog item.
pub const MAXIMUM_BLOCKING_REASONS: usize = 16;
/// Maximum ordered guidance steps per catalog item.
pub const MAXIMUM_GUIDANCE_STEPS: usize = 8;
/// Maximum active leased digests reported per package-backed item.
pub const MAXIMUM_LEASED_DIGESTS: usize = 16;

/// Closed enhancements catalog wire operations.
#[derive(Clone, Copy, Debug)]
pub enum Operation {
    /// Read-only authoritative enhancements catalog.
    Catalog,
}

impl Operation {
    /// Returns the exact negotiated wire specification.
    ///
    /// # Panics
    /// Static operation identities are guaranteed valid.
    pub fn spec(self) -> OperationSpec {
        match self {
            Self::Catalog => OperationSpec {
                protocol: rsi_api_protocol::wire_contract!(),
                id: OperationId::new("enhancements", "catalog", 1)
                    .expect("static enhancements operation"),
                access: OperationAccess::Credential,
                class: OperationClass::Data,
                effect: OperationEffect::Read,
                encoding: RequestEncoding::Json,
                maximum_request_bytes: 1024,
                maximum_response_bytes: 64 * 1024,
            },
        }
    }
}

/// Fixed build edition of the running Host binary.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HostEdition {
    /// Slim default build edition.
    Core,
    /// Full build edition linking built-in enhancements.
    Full,
}

/// Outcome of the owner-fenced `PackageStore` observation for this catalog read.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PackageAuthorityAccess {
    /// Caller satisfies the `PackageMarket` owner fence and store observation succeeded.
    Owner,
    /// Caller lacks `PackageMarket` ownership; package details are omitted.
    OwnerOnly,
    /// Caller is owner, but the package store was busy or unreadable during this read;
    /// package details are omitted rather than fabricating a negative selection.
    Unavailable,
}

/// Logical grouping of an official catalog item.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EnhancementCategory {
    /// Shared optional runtime prerequisite (`node-runtime`).
    Runtime,
    /// Built-in enhancement capability compiled under the `full` edition.
    Builtin,
    /// Independently packaged official capability (`web`, `desktop`, `ssh-helper`).
    Package,
}

/// Dimension 1: whether the active Host binary and platform can provide this item.
#[expect(
    clippy::struct_excessive_bools,
    reason = "Four independent wire-schema availability flags"
)]
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HostAvailability {
    /// Whether this capability is compiled/supported in the running Host build.
    pub compiled: bool,
    /// Whether the running operating system supports this capability.
    pub platform_supported: bool,
    /// Whether enabling this capability requires an operator-configured Node.js runtime.
    pub requires_node_runtime: bool,
    /// Whether the required Node.js runtime prerequisite is currently missing or unconfigured.
    pub missing_runtime_config: bool,
}

/// Admitted provenance of a selected package; local packages never gain official trust.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum PackageProvenance {
    /// Explicitly installed local source package directory (never badged official).
    Local,
    /// Signed repository package verified under an operator-pinned public key.
    Signed {
        /// Verified repository authority name (matches `rsi-packages` 1..=128 byte identifier grammar).
        repository: String,
        /// Verified positive repository publication sequence as a canonical lossless decimal u64 string.
        sequence: String,
    },
}

/// Dimension 2: installed selection vs currently leased package generations (owner-only).
///
/// Package leases protect generation bytes from garbage collection; holding a lease
/// does not by itself prove a feature listener is serving or that a Host restart is required.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PackageState {
    /// Package name in `PackageStore`.
    pub name: String,
    /// Selected manifest SHA-256 in `PackageStore`, if installed.
    pub selected_digest: Option<String>,
    /// Exact admitted provenance for `selected_digest`, if installed.
    pub provenance: Option<PackageProvenance>,
    /// Sorted unique manifest SHA-256 digests currently pinned by OS leases (bounded).
    pub leased_digests: Vec<String>,
    /// True when more than `MAXIMUM_LEASED_DIGESTS` leased generations exist for this package.
    pub leased_digests_truncated: bool,
    /// True when any live lease pins a digest that differs from `selected_digest`.
    pub stale_lease_present: bool,
}

/// Write-path readiness derived directly from owning preconditions.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConfigurationStatus {
    /// Ready for direct single-leaf reviewed preview (`profile-leaves/preview/4`).
    Ready,
    /// Blocked by one or more domain-owned `blocking_reasons`.
    Blocked,
    /// Requires multi-step Profile, Agent preset, or package-level workflow.
    Guided,
    /// Unsupported on the current target operating system.
    Unsupported,
}

/// Edit model supported for this enhancement item.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EditableLeafMode {
    /// Owner-managed Settings switch in the installed Profile.
    LiveSetting,
    /// One toggleable Host Profile leaf with direct reviewed preview/commit.
    SingleLeaf,
    /// Multiple ordered Host Profile leaves or non-default fragment setup.
    MultiStep,
    /// Agent-scoped preset configuration rather than a single Host Profile leaf.
    AgentPreset,
    /// Installed and updated as an independent package rather than a Host Profile leaf.
    PackageOnly,
    /// No configuration edit path applies on this Host.
    None,
}

/// Structured next-action hint paired with `configuration.status`.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NextAction {
    /// Open the live capability settings.
    OpenSettings,
    /// Open reviewed single-leaf preview (`profile-leaves/preview/4`).
    PreviewLeafEdit,
    /// Copy the built-in read-only `standard` Host Profile into a writable user Profile.
    CopyProfile,
    /// Request an explicit Local scope grant for the target leaf mutation.
    RequestGrant,
    /// Configure an explicit Node.js binary path for `rsi.node.runtime` or `program-runtime` first.
    ConfigureNodeRuntime,
    /// Follow the ordered `guidance_steps` (Host Profile tab, Agent presets, or CLI).
    FollowGuidedSteps,
    /// Manage the independent package through `PackageMarket` or local CLI.
    ManagePackage,
    /// Rebuild or upgrade the Host to the `full` edition.
    UpgradeToFull,
    /// No action available.
    None,
}

/// Dimension 3: write-path configuration readiness directly derived from owning preconditions.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ConfigurationReadiness {
    /// Current readiness classification.
    pub status: ConfigurationStatus,
    /// Edit model for this item.
    pub editable_leaf_mode: EditableLeafMode,
    /// Exact Host Profile leaf target when resolved in the selected writable user Profile.
    pub target: Option<Target>,
    /// Proposed next boolean flag when `editable_leaf_mode == SingleLeaf` and `target` is resolved.
    pub proposed_enabled: Option<bool>,
    /// Domain-owned opaque blocking reason codes (e.g. `profile.read_only`, `auth.missing_grant`).
    pub blocking_reasons: Vec<String>,
    /// Recommended next step consistent with `status` and `blocking_reasons`.
    pub next_action: NextAction,
    /// Ordered domain step keys for multi-step, preset, or package guidance.
    pub guidance_steps: Vec<String>,
}

/// Live observed lifecycle state reported by the running Host.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ObservedState {
    /// All desired feature instances are active.
    Active,
    /// Some feature instances are active while others remain disabled, pending, or absent.
    Partial,
    /// Desired enabled, awaiting convergence.
    Pending,
    /// Activation or deactivation currently in progress.
    Loading,
    /// Observed failure diagnostic on one or more feature instances.
    Failed,
    /// Present in profile but currently disabled.
    Disabled,
    /// Not declared in the running Host profile.
    Absent,
    /// Live runtime state is not directly observed by `ProfileControlContract` (e.g. package or Agent-scoped).
    Unknown,
}

/// Dimension 4: live effective Host runtime state, separate from source publication.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RuntimeState {
    /// Desired enabled state in the active Host Profile (or `None` when not Host-Profile governed).
    pub desired_enabled: Option<bool>,
    /// Observed live state on the running Host.
    pub observed_state: ObservedState,
    /// Item-scoped restart indicator (distinct from Host-wide `EnhancementCatalog::restart_required`).
    pub restart_required: bool,
    /// Whether existing Sessions pin their own generation and are not mutated retroactively.
    pub session_pinned_note: bool,
}

/// One entry in the read-only official enhancements catalog.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EnhancementItem {
    /// Stable catalog identifier (e.g. `node-runtime`, `lsp`, `browser`, `web`).
    pub id: String,
    /// Logical item category.
    pub category: EnhancementCategory,
    /// Dimension 1: Host binary and platform availability.
    pub availability: HostAvailability,
    /// Dimension 2: Owner-fenced package selection and leased generations.
    pub package: Option<PackageState>,
    /// Dimension 3: Direct write-path configuration readiness.
    pub configuration: ConfigurationReadiness,
    /// Dimension 4: Live observed Host runtime state.
    pub runtime: RuntimeState,
}

/// Read-only response from `enhancements/catalog/1`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EnhancementCatalog {
    /// Running Host epoch that produced this observation.
    pub host_epoch: HostEpoch,
    /// Compiled edition of the running Host binary.
    pub edition: HostEdition,
    /// Sorted enhancement capability IDs compiled into this Host binary.
    pub compiled_capabilities: Vec<String>,
    /// Active writable user Host Profile ID, if readable and writable.
    pub selected_profile: Option<String>,
    /// Whether the Host is currently running a readable, writable user Profile.
    pub profile_writable: bool,
    /// Package store observation authority and availability outcome.
    pub package_authority: PackageAuthorityAccess,
    /// Domain-owned opaque reason when `package_authority == Unavailable`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub package_unavailable_reason: Option<String>,
    /// Host-wide restart-required indicator from `ProfileControlContract`.
    pub restart_required: bool,
    /// Authoritative enhancement catalog entries.
    pub items: Vec<EnhancementItem>,
}

fn valid_token(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 64
        && value
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b"._-".contains(&b))
}

/// Matches `rsi_packages::validate_identifier` (1..=128 ASCII lowercase/digits/`._-`, no boundary dots).
fn valid_package_identifier(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 128
        && !value.starts_with('.')
        && !value.ends_with('.')
        && value
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b"._-".contains(&b))
}

fn valid_step(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 128
        && value
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b"._-:".contains(&b))
}

fn valid_sha256(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

impl EnhancementCatalog {
    /// Validates externally decoded bounds and invariants before exposing the catalog.
    pub fn validate(&self, expected_epoch: &HostEpoch) -> Result<()> {
        if &self.host_epoch != expected_epoch {
            return Err(ApiError::Invalid(
                "enhancements catalog host epoch mismatch".into(),
            ));
        }
        if self.compiled_capabilities.len() > 32
            || !self.compiled_capabilities.iter().all(|c| valid_token(c))
            || self
                .compiled_capabilities
                .windows(2)
                .any(|pair| pair[0] >= pair[1])
        {
            return Err(ApiError::Invalid("invalid compiled capability list".into()));
        }
        if self.profile_writable && self.selected_profile.is_none() {
            return Err(ApiError::Invalid(
                "writable profile requires selected profile".into(),
            ));
        }
        match (self.package_authority, &self.package_unavailable_reason) {
            (PackageAuthorityAccess::Unavailable, Some(reason)) if valid_token(reason) => {}
            (PackageAuthorityAccess::Unavailable, _) => {
                return Err(ApiError::Invalid(
                    "unavailable package authority requires a valid reason".into(),
                ));
            }
            (_, Some(_)) => {
                return Err(ApiError::Invalid(
                    "package_unavailable_reason is only valid when package_authority is unavailable"
                        .into(),
                ));
            }
            (_, None) => {}
        }
        if self.items.len() > MAXIMUM_ITEMS {
            return Err(ApiError::Invalid(
                "enhancements catalog exceeds item bound".into(),
            ));
        }
        let mut seen = std::collections::BTreeSet::new();
        for item in &self.items {
            self.validate_item(item, &mut seen)?;
        }
        Ok(())
    }

    fn validate_item<'a>(
        &self,
        item: &'a EnhancementItem,
        seen: &mut std::collections::BTreeSet<&'a str>,
    ) -> Result<()> {
        if !valid_token(&item.id) || !seen.insert(item.id.as_str()) {
            return Err(ApiError::Invalid(
                "invalid or duplicate enhancement id".into(),
            ));
        }
        if self.package_authority != PackageAuthorityAccess::Owner && item.package.is_some() {
            return Err(ApiError::Invalid(
                "package state must be omitted unless package_authority is owner".into(),
            ));
        }
        if let Some(pkg) = &item.package {
            validate_package_state(pkg)?;
        }
        validate_configuration_readiness(&item.configuration)
    }
}

fn validate_package_state(pkg: &PackageState) -> Result<()> {
    if !valid_package_identifier(&pkg.name) {
        return Err(ApiError::Invalid("invalid package name".into()));
    }
    if let Some(digest) = &pkg.selected_digest
        && !valid_sha256(digest)
    {
        return Err(ApiError::Invalid("invalid selected package digest".into()));
    }
    if pkg.selected_digest.is_none() && pkg.provenance.is_some() {
        return Err(ApiError::Invalid(
            "unselected package cannot report provenance".into(),
        ));
    }
    if let Some(PackageProvenance::Signed {
        repository,
        sequence,
    }) = &pkg.provenance
    {
        if !valid_package_identifier(repository) {
            return Err(ApiError::Invalid("invalid repository authority".into()));
        }
        let Some(parsed) = rsi_api_protocol::parse_decimal_u64(sequence) else {
            return Err(ApiError::Invalid("invalid repository sequence".into()));
        };
        if parsed == 0 {
            return Err(ApiError::Invalid(
                "repository sequence must be positive".into(),
            ));
        }
    }
    if pkg.leased_digests.len() > MAXIMUM_LEASED_DIGESTS
        || !pkg.leased_digests.iter().all(|d| valid_sha256(d))
        || pkg.leased_digests.windows(2).any(|pair| pair[0] >= pair[1])
    {
        return Err(ApiError::Invalid("invalid leased package digests".into()));
    }
    Ok(())
}

fn validate_configuration_readiness(cfg: &ConfigurationReadiness) -> Result<()> {
    if let Some(target) = &cfg.target {
        target.validate()?;
    }
    if cfg.status == ConfigurationStatus::Ready
        && (cfg.editable_leaf_mode != EditableLeafMode::SingleLeaf
            || cfg.target.is_none()
            || cfg.proposed_enabled.is_none()
            || !cfg.blocking_reasons.is_empty())
    {
        return Err(ApiError::Invalid(
            "ready enhancement must specify single-leaf target, proposed state, and no blocking reasons"
                .into(),
        ));
    }
    if cfg.blocking_reasons.len() > MAXIMUM_BLOCKING_REASONS
        || !cfg.blocking_reasons.iter().all(|r| valid_token(r))
    {
        return Err(ApiError::Invalid(
            "invalid enhancement blocking reasons".into(),
        ));
    }
    if cfg.guidance_steps.len() > MAXIMUM_GUIDANCE_STEPS
        || !cfg.guidance_steps.iter().all(|s| valid_step(s))
    {
        return Err(ApiError::Invalid(
            "invalid enhancement guidance steps".into(),
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_epoch() -> HostEpoch {
        HostEpoch::from_bytes([7; 16])
    }

    fn base_catalog(epoch: HostEpoch) -> EnhancementCatalog {
        EnhancementCatalog {
            host_epoch: epoch,
            edition: HostEdition::Core,
            compiled_capabilities: vec![],
            selected_profile: None,
            profile_writable: false,
            package_authority: PackageAuthorityAccess::OwnerOnly,
            package_unavailable_reason: None,
            restart_required: false,
            items: vec![EnhancementItem {
                id: "node-runtime".into(),
                category: EnhancementCategory::Runtime,
                availability: HostAvailability {
                    compiled: true,
                    platform_supported: true,
                    requires_node_runtime: true,
                    missing_runtime_config: true,
                },
                package: None,
                configuration: ConfigurationReadiness {
                    status: ConfigurationStatus::Blocked,
                    editable_leaf_mode: EditableLeafMode::SingleLeaf,
                    target: None,
                    proposed_enabled: None,
                    blocking_reasons: vec!["profile.read_only".into()],
                    next_action: NextAction::CopyProfile,
                    guidance_steps: vec!["copy_writable_profile".into()],
                },
                runtime: RuntimeState {
                    desired_enabled: Some(false),
                    observed_state: ObservedState::Disabled,
                    restart_required: false,
                    session_pinned_note: false,
                },
            }],
        }
    }

    #[test]
    fn catalog_validation_enforces_epoch_owner_fence_and_ready_invariants() {
        let epoch = sample_epoch();
        let catalog = base_catalog(epoch.clone());
        catalog.validate(&epoch).unwrap();

        let other = HostEpoch::from_bytes([9; 16]);
        assert!(catalog.validate(&other).is_err());

        // Non-owner cannot carry package state.
        let mut leaked = catalog.clone();
        leaked.items[0].package = Some(PackageState {
            name: "web".into(),
            selected_digest: Some("a".repeat(64)),
            provenance: Some(PackageProvenance::Local),
            leased_digests: vec![],
            leased_digests_truncated: false,
            stale_lease_present: false,
        });
        assert!(leaked.validate(&epoch).is_err());

        // Unavailable package authority requires a reason and omits package state.
        let mut unavailable = catalog.clone();
        unavailable.package_authority = PackageAuthorityAccess::Unavailable;
        assert!(unavailable.validate(&epoch).is_err());
        unavailable.package_unavailable_reason = Some("package_store.busy".into());
        unavailable.validate(&epoch).unwrap();

        // Ready must have target + proposed_enabled + empty blocking_reasons.
        let mut bogus_ready = catalog;
        bogus_ready.items[0].configuration.status = ConfigurationStatus::Ready;
        assert!(bogus_ready.validate(&epoch).is_err());
    }

    #[test]
    fn signed_repository_authority_accepts_128_bytes_rejects_boundary_dots_and_preserves_large_u64()
    {
        let epoch = sample_epoch();
        let mut catalog = base_catalog(epoch.clone());
        catalog.package_authority = PackageAuthorityAccess::Owner;

        for (len, ok) in [(64, true), (65, true), (128, true), (129, false)] {
            catalog.items[0].package = Some(PackageState {
                name: "web".into(),
                selected_digest: Some("a".repeat(64)),
                provenance: Some(PackageProvenance::Signed {
                    repository: "r".repeat(len),
                    // First integer exceeding JS Number.MAX_SAFE_INTEGER (2^53) stays lossless.
                    sequence: "9007199254740993".into(),
                }),
                leased_digests: vec![],
                leased_digests_truncated: false,
                stale_lease_present: false,
            });
            assert_eq!(catalog.validate(&epoch).is_ok(), ok, "len={len}");
        }

        for bad_repo in [".leading", "trailing."] {
            catalog.items[0].package = Some(PackageState {
                name: "web".into(),
                selected_digest: Some("a".repeat(64)),
                provenance: Some(PackageProvenance::Signed {
                    repository: bad_repo.into(),
                    sequence: "1".into(),
                }),
                leased_digests: vec![],
                leased_digests_truncated: false,
                stale_lease_present: false,
            });
            assert!(catalog.validate(&epoch).is_err(), "repo={bad_repo}");
        }

        // Zero or non-canonical sequence is rejected.
        for bad_seq in ["0", "01", "-1", ""] {
            catalog.items[0].package = Some(PackageState {
                name: "web".into(),
                selected_digest: Some("a".repeat(64)),
                provenance: Some(PackageProvenance::Signed {
                    repository: "official".into(),
                    sequence: bad_seq.into(),
                }),
                leased_digests: vec![],
                leased_digests_truncated: false,
                stale_lease_present: false,
            });
            assert!(catalog.validate(&epoch).is_err(), "seq={bad_seq}");
        }
    }

    #[test]
    fn operation_spec_uses_configuration_protocol_and_read_effect() {
        let spec = Operation::Catalog.spec();
        assert_eq!(spec.protocol, crate::protocol_descriptor());
        assert_eq!(spec.id.domain(), "enhancements");
        assert_eq!(spec.id.name(), "catalog");
        assert_eq!(spec.id.version(), 1);
        assert_eq!(spec.access, OperationAccess::Credential);
        assert_eq!(spec.effect, OperationEffect::Read);
    }
}
