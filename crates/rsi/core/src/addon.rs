use rsi_agent_composition::AgentContributionCatalog;
use rsi_host::{HostBuilder, HostError, HostLimits, ProfileFragment};
use rsi_meta::{
    ActivationPlan, FactoryIdentity, LocalContract, LocalEvent, PluginFactory, ResolvedFactory,
    UpdateMode,
};
use serde::Serialize;
use serde_json::Value;
use sha2::{Digest as _, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, OnceLock};

/// Maximum descriptive JSON bytes retained by one factory.
pub const MAXIMUM_FACTORY_DESCRIPTION_BYTES: usize = 65_536;
/// Maximum addon declarations in a frozen product assembly.
pub const MAXIMUM_STANDARD_ADDONS: usize = 128;
/// Maximum total serialized factory description bytes in one frozen assembly.
pub const MAXIMUM_ADDON_DESCRIPTION_BYTES: usize = 4 * 1024 * 1024;
/// Maximum nesting in descriptive configuration schemas.
pub const MAXIMUM_ADDON_SCHEMA_DEPTH: usize = 64;
/// Maximum explicit platform names in an addon declaration.
pub const MAXIMUM_ADDON_PLATFORMS: usize = 32;

/// Explicit placement of an ordinary addon factory or Profile fragment.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AddonScope {
    /// Independent service providers and explicitly enabled domain endpoints.
    Service,
    /// Contributions admitted only into a sealed Agent generation.
    Agent,
    /// Application behavior and build-time presentation assets.
    Application,
    /// Remote domain adapters; transport and endpoint authority remain independent.
    Client,
}

/// Public authoring information, borrowed from a catalog or owned by a snapshot.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct AddonFactoryDescription<Text = String, Identity = FactoryIdentity, Schema = Value> {
    /// Owning addon identity.
    pub addon: Text,
    /// Exact catalog plugin identity.
    pub plugin: Text,
    /// Selected composition role.
    pub scope: AddonScope,
    /// Exact linked revision or native artifact provenance.
    pub identity: Identity,
    /// Meta update behavior.
    pub update_mode: Text,
    /// Bounded human-readable description.
    pub summary: Text,
    /// Optional descriptive configuration schema. Prepare remains authoritative.
    pub configuration_schema: Option<Schema>,
}

type Description<'a> = AddonFactoryDescription<&'a str, &'a FactoryIdentity, &'a Value>;

impl Description<'_> {
    /// Copies the selected row for a snapshot independent of the catalog.
    pub fn into_owned(self) -> AddonFactoryDescription {
        AddonFactoryDescription {
            addon: self.addon.to_owned(),
            plugin: self.plugin.to_owned(),
            scope: self.scope,
            identity: self.identity.clone(),
            update_mode: self.update_mode.to_owned(),
            summary: self.summary.to_owned(),
            configuration_schema: self.configuration_schema.cloned(),
        }
    }
}

#[derive(Debug)]
struct Factory {
    scope: AddonScope,
    resolved: ResolvedFactory,
    metadata: Option<Box<Metadata>>,
}

#[derive(Debug)]
struct Metadata {
    summary: String,
    schema: Option<Value>,
}

impl Factory {
    fn description<'a>(&'a self, addon: &'a str, plugin: &'a str) -> Description<'a> {
        AddonFactoryDescription {
            addon,
            plugin,
            scope: self.scope,
            identity: self.resolved.identity(),
            update_mode: match self.resolved.update_mode() {
                UpdateMode::Replayable => "replayable",
                UpdateMode::RestartRequired => "restart_required",
            },
            summary: self.metadata.as_ref().map_or("", |m| &m.summary),
            configuration_schema: self.metadata.as_ref().and_then(|m| m.schema.as_ref()),
        }
    }
}

type RegisterMarker = fn(&mut HostBuilder) -> rsi_host::Result<()>;
type RegisterAgentMarker = fn(&mut AgentContributionCatalog) -> rsi_meta_profile::Result<()>;

#[derive(Debug)]
struct Marker {
    scope: AddonScope,
    lane: &'static str,
    key: &'static str,
    register: RegisterMarker,
    register_agent: RegisterAgentMarker,
    generation_isolated: bool,
}

#[derive(Debug)]
struct DomainExport {
    key: &'static str,
    publish: for<'a> fn(&mut ActivationPlan, DomainLookup<'a>) -> rsi_meta::Result<()>,
}

#[derive(Clone, Copy)]
pub(crate) enum DomainLookup<'a> {
    Local(&'a crate::ServiceHostConnection),
    Remote(&'a crate::ProfileOwner),
    #[cfg(any(target_os = "linux", windows))]
    Service(&'a crate::RunningRsi),
}
impl DomainLookup<'_> {
    fn lookup<C: LocalContract>(self) -> Option<Arc<C::Service>> {
        match self {
            Self::Local(connection) => connection.lookup_addon::<C>(),
            Self::Remote(profile) => profile.lookup_local::<C>(),
            #[cfg(any(target_os = "linux", windows))]
            Self::Service(service) => service.lookup_addon::<C>(),
        }
    }
}

/// Explicit mutable declaration; building executes no factory code.
#[derive(Debug)]
pub struct StandardAddonBuilder {
    addon: Declaration,
}

/// Immutable addon declaration. A Profile separately chooses activation.
#[derive(Clone, Debug)]
pub struct StandardAddon(Arc<Declaration>);

#[derive(Debug)]
struct Declaration {
    id: String,
    platforms: BTreeSet<String>,
    factories: BTreeMap<String, Factory>,
    markers: Vec<Marker>,
    fragments: Vec<(AddonScope, ProfileFragment)>,
    exports: Vec<DomainExport>,
    portable_isolations: BTreeSet<String>,
}

impl Declaration {
    fn descriptions(&self) -> impl Iterator<Item = Description<'_>> {
        self.factories
            .iter()
            .map(|(plugin, factory)| factory.description(&self.id, plugin))
    }

    fn register_bindings(
        &self,
        builder: &mut HostBuilder,
        scope: AddonScope,
    ) -> rsi_host::Result<()> {
        for marker in self.markers.iter().filter(|marker| marker.scope == scope) {
            (marker.register)(builder)?;
        }
        for (_, fragment) in self.fragments.iter().filter(|(role, _)| *role == scope) {
            builder.register_fragment(fragment.clone())?;
        }
        Ok(())
    }
}

impl StandardAddonBuilder {
    /// Starts a portable declaration with an explicit product identity.
    pub fn new(id: impl Into<String>) -> Self {
        Self {
            addon: Declaration {
                id: id.into(),
                platforms: BTreeSet::new(),
                factories: BTreeMap::new(),
                markers: Vec::new(),
                fragments: Vec::new(),
                exports: Vec::new(),
                portable_isolations: BTreeSet::new(),
            },
        }
    }

    /// Restricts this declaration to exact Host platform strings (for example linux-x86_64).
    /// An empty set is portable; an unsupported platform fails instead of silently omitting code.
    pub fn platforms(
        &mut self,
        platforms: impl IntoIterator<Item = String>,
    ) -> rsi_host::Result<&mut Self> {
        let mut selected = BTreeSet::new();
        for platform in platforms {
            if selected.len() >= MAXIMUM_ADDON_PLATFORMS {
                return Err(capacity("addon platforms", MAXIMUM_ADDON_PLATFORMS));
            }
            identifier("addon platform", &platform)?;
            selected.insert(platform);
        }
        self.addon.platforms = selected;
        Ok(self)
    }

    /// Declares a linked Service factory without enabling it.
    pub fn register_linked(
        &mut self,
        plugin: impl Into<rsi_meta::PluginId>,
        revision: impl Into<Arc<str>>,
        mode: UpdateMode,
        implementation: Arc<dyn PluginFactory>,
    ) -> rsi_host::Result<&mut Self> {
        self.register_factory(AddonScope::Service, plugin, revision, mode, implementation)
    }

    /// Declares one factory in its explicit composition role.
    pub fn register_factory(
        &mut self,
        scope: AddonScope,
        plugin: impl Into<rsi_meta::PluginId>,
        revision: impl Into<Arc<str>>,
        mode: UpdateMode,
        implementation: Arc<dyn PluginFactory>,
    ) -> rsi_host::Result<&mut Self> {
        self.register_resolved(
            scope,
            ResolvedFactory::linked(plugin, revision, mode, implementation),
        )
    }

    /// Declares exact trusted resolver provenance without enabling or executing it.
    /// Native factories come from the embedder's existing `NativeCatalog`.
    pub fn register_resolved(
        &mut self,
        scope: AddonScope,
        resolved: ResolvedFactory,
    ) -> rsi_host::Result<&mut Self> {
        let limits = HostLimits::default();
        let plugin = limits.validate_factory_identity(resolved.identity())?;
        if self.addon.factories.contains_key(plugin.as_str()) {
            return Err(HostError::DuplicatePlugin {
                plugin: plugin.clone(),
            });
        }
        if self.addon.factories.len() >= limits.maximum_factories {
            return Err(capacity("addon factories", limits.maximum_factories));
        }
        self.addon.factories.insert(
            plugin.as_str().to_owned(),
            Factory {
                scope,
                resolved,
                metadata: None,
            },
        );
        Ok(self)
    }

    /// Gives each Agent generation a fresh mapping for an explicit Portable key.
    pub fn isolate_agent_portable(
        &mut self,
        key: impl Into<String>,
    ) -> rsi_host::Result<&mut Self> {
        let key = key.into();
        AgentContributionCatalog::validate_portable_key(&key)
            .map_err(|error| profile_error(&error))?;
        if self.addon.portable_isolations.len() >= rsi_agent_composition::MAXIMUM_CATALOG_MARKERS
            && !self.addon.portable_isolations.contains(&key)
        {
            return Err(capacity(
                "Agent Portable isolation keys",
                rsi_agent_composition::MAXIMUM_CATALOG_MARKERS,
            ));
        }
        self.addon.portable_isolations.insert(key);
        Ok(self)
    }

    /// Attaches bounded descriptive metadata to an already declared factory.
    pub fn describe_factory(
        &mut self,
        plugin: &str,
        summary: impl Into<String>,
        configuration_schema: Option<Value>,
    ) -> rsi_host::Result<&mut Self> {
        if let Some(schema) = &configuration_schema {
            validate_schema_depth(schema)?;
        }
        let factory = self.addon.factories.get_mut(plugin).ok_or_else(|| {
            HostError::Bootstrap(format!("cannot describe undeclared factory `{plugin}`"))
        })?;
        let summary = summary.into();
        let mut description = factory.description(&self.addon.id, plugin);
        description.summary = &summary;
        description.configuration_schema = configuration_schema.as_ref();
        measure_compact_json(&description, MAXIMUM_FACTORY_DESCRIPTION_BYTES).map_err(|()| {
            HostError::Bootstrap("factory description exceeds its byte limit".into())
        })?;
        factory.metadata = Some(Box::new(Metadata {
            summary,
            schema: configuration_schema,
        }));
        Ok(self)
    }

    /// Declares an exact Service Local marker. Exact repeats are shared during assembly.
    pub fn register_local_contract<C: LocalContract>(&mut self) -> rsi_host::Result<&mut Self> {
        self.register_local_contract_at::<C>(AddonScope::Service)
    }

    /// Declares an exact Local marker in a selected composition role.
    pub fn register_local_contract_at<C: LocalContract>(
        &mut self,
        scope: AddonScope,
    ) -> rsi_host::Result<&mut Self> {
        self.local_marker::<C>(scope, false)
    }

    /// Declares an Agent Local provider whose binding belongs to each generation.
    /// Only isolated markers use a distinct digest lane; shared markers retain
    /// their identity when this capability is unused.
    pub fn isolate_agent_local<C: LocalContract>(&mut self) -> rsi_host::Result<&mut Self> {
        self.local_marker::<C>(AddonScope::Agent, true)
    }

    fn local_marker<C: LocalContract>(
        &mut self,
        scope: AddonScope,
        generation_isolated: bool,
    ) -> rsi_host::Result<&mut Self> {
        self.marker(
            scope,
            "local",
            C::KEY,
            |builder| {
                if !builder.has_local_contract::<C>() {
                    builder.register_local_contract::<C>()?;
                }
                Ok(())
            },
            if generation_isolated {
                AgentContributionCatalog::isolate_local_contract::<C>
            } else {
                AgentContributionCatalog::register_local_contract::<C>
            },
            generation_isolated,
        )
    }

    /// Declares an exact event marker in a selected composition role.
    pub fn register_local_event_at<E: LocalEvent>(
        &mut self,
        scope: AddonScope,
    ) -> rsi_host::Result<&mut Self> {
        self.marker(
            scope,
            "event",
            E::KEY,
            |builder| {
                if !builder.has_local_event::<E>() {
                    builder.register_local_event::<E>()?;
                }
                Ok(())
            },
            AgentContributionCatalog::register_local_event::<E>,
            false,
        )
    }

    fn marker(
        &mut self,
        scope: AddonScope,
        lane: &'static str,
        key: &'static str,
        register: RegisterMarker,
        register_agent: RegisterAgentMarker,
        generation_isolated: bool,
    ) -> rsi_host::Result<&mut Self> {
        if self.addon.markers.len() >= HostLimits::default().maximum_local_contracts {
            return Err(capacity(
                "addon markers",
                HostLimits::default().maximum_local_contracts,
            ));
        }
        self.addon.markers.push(Marker {
            scope,
            lane,
            key,
            register,
            register_agent,
            generation_isolated,
        });
        Ok(self)
    }

    /// Explicitly forwards one domain capability into its application from the selected
    /// embedded service or remote client. Both domain implementations remain addon-owned.
    pub fn export_domain<C: LocalContract>(&mut self) -> rsi_host::Result<&mut Self> {
        if self.addon.exports.iter().any(|export| export.key == C::KEY) {
            return Err(HostError::Bootstrap(format!(
                "duplicate exported domain `{}`",
                C::KEY
            )));
        }
        for scope in [
            AddonScope::Service,
            AddonScope::Client,
            AddonScope::Application,
        ] {
            self.register_local_contract_at::<C>(scope)?;
        }
        self.addon.exports.push(DomainExport {
            key: C::KEY,
            publish: |plan, source| {
                let service = source.lookup::<C>().ok_or_else(|| {
                    rsi_meta::MetaError::Activation(format!(
                        "declared addon domain `{}` is unavailable",
                        C::KEY
                    ))
                })?;
                let supply = plan.context().provide_local::<C>(service)?;
                plan.defer(
                    "withdraw addon domain",
                    Box::new(move || {
                        Box::pin(async move {
                            drop(supply);
                            Ok(())
                        })
                    }),
                )
            },
        });
        Ok(self)
    }

    /// Declares an explicit Service Profile fragment, including any selected activations.
    pub fn register_fragment(&mut self, fragment: ProfileFragment) -> rsi_host::Result<&mut Self> {
        self.register_fragment_at(AddonScope::Service, fragment)
    }

    /// Declares an explicit fragment for a selected product role.
    pub fn register_fragment_at(
        &mut self,
        scope: AddonScope,
        fragment: ProfileFragment,
    ) -> rsi_host::Result<&mut Self> {
        if scope == AddonScope::Agent {
            return Err(HostError::Bootstrap(
                "Agent activation is selected by its preset Profile".into(),
            ));
        }
        if self.addon.fragments.len() >= HostLimits::default().maximum_fragments {
            return Err(capacity(
                "addon fragments",
                HostLimits::default().maximum_fragments,
            ));
        }
        self.addon.fragments.push((scope, fragment));
        Ok(self)
    }

    /// Freezes and structurally checks the declaration without prepare or activation.
    pub fn build(self) -> rsi_host::Result<StandardAddon> {
        identifier("addon", &self.addon.id)?;
        let addon = StandardAddon(Arc::new(self.addon));
        StandardAddonSet::validate(std::slice::from_ref(&addon))?;
        Ok(addon)
    }
}

/// Frozen declarations shared by product preview, compiler, and startup paths.
#[derive(Clone, Debug, Default)]
pub struct StandardAddonSet(Arc<Frozen>);

#[derive(Debug, Default)]
struct Frozen {
    members: Vec<StandardAddon>,
    digest: OnceLock<String>,
}

impl StandardAddonSet {
    fn from_members(members: Vec<StandardAddon>) -> Self {
        Self(Arc::new(Frozen {
            members,
            digest: OnceLock::new(),
        }))
    }

    fn declarations(&self) -> impl Iterator<Item = &Declaration> {
        self.0.members.iter().map(|addon| addon.0.as_ref())
    }

    #[cfg(target_os = "linux")]
    pub(crate) fn self_contained_service_entries(&self) -> bool {
        self.declarations().all(|addon| {
            addon.fragments.iter().all(|(scope, fragment)| {
                if *scope != AddonScope::Service {
                    return true;
                }
                // Programmable fragments expose no flat entries. Their patches
                // must resolve against the shared catalog before adding the daemon.
                let entries = fragment.entries();
                !entries.is_empty()
                    && entries.iter().all(|entry| {
                        rsi_counters::observe!(Verification);
                        addon
                            .factories
                            .get(entry.plugin().as_str())
                            .is_some_and(|factory| factory.scope == AddonScope::Service)
                    })
            })
        })
    }

    #[cfg(unix)]
    pub(crate) fn same_generation(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }

    pub(crate) fn exported_contracts(&self) -> impl Iterator<Item = (&str, &str)> {
        self.declarations().flat_map(|addon| {
            addon
                .exports
                .iter()
                .map(|export| (addon.id.as_str(), export.key))
        })
    }
    /// Freezes an ordered set, rejecting all duplicate identities before use.
    pub fn new(addons: impl IntoIterator<Item = StandardAddon>) -> rsi_host::Result<Self> {
        let members: Vec<_> = addons
            .into_iter()
            .take(MAXIMUM_STANDARD_ADDONS + 1)
            .collect();
        if members.len() > MAXIMUM_STANDARD_ADDONS {
            return Err(capacity("standard addons", MAXIMUM_STANDARD_ADDONS));
        }
        // A single declaration was already checked by its builder.
        if members.len() > 1 {
            Self::validate(&members)?;
        }
        Ok(Self::from_members(members))
    }

    fn validate(members: &[StandardAddon]) -> rsi_host::Result<()> {
        let mut ids = BTreeSet::new();
        let mut plugins = BTreeSet::new();
        let mut exports = BTreeSet::new();
        let limits = HostLimits::default();
        let default_bytes = default_description_ceiling(&limits);
        let mut description_ceiling = 0;
        let mut portable_keys = BTreeSet::new();
        let max_factories = limits.maximum_factories;
        for StandardAddon(addon) in members {
            if !ids.insert(&addon.id) {
                return Err(HostError::Bootstrap(format!(
                    "duplicate addon `{}`",
                    addon.id
                )));
            }
            for (plugin, factory) in &addon.factories {
                if plugins.len() >= max_factories {
                    return Err(capacity("addon factories", max_factories));
                }
                if !plugins.insert(plugin) {
                    return Err(HostError::DuplicatePlugin {
                        plugin: plugin.clone().into(),
                    });
                }
                description_ceiling += if factory.metadata.is_some() {
                    MAXIMUM_FACTORY_DESCRIPTION_BYTES
                } else {
                    default_bytes
                };
            }
            for export in &addon.exports {
                if !exports.insert(export.key) {
                    return Err(HostError::Bootstrap(format!(
                        "duplicate exported domain `{}`",
                        export.key
                    )));
                }
            }
            if members.len() > 1 {
                for key in &addon.portable_isolations {
                    portable_keys.insert(key);
                    if portable_keys.len() > rsi_agent_composition::MAXIMUM_CATALOG_MARKERS {
                        return Err(capacity(
                            "Agent Portable isolation keys",
                            rsi_agent_composition::MAXIMUM_CATALOG_MARKERS,
                        ));
                    }
                }
            }
        }
        if rsi_counters::observe!(
            Budgets,
            description_ceiling > MAXIMUM_ADDON_DESCRIPTION_BYTES
        ) {
            let mut remaining = MAXIMUM_ADDON_DESCRIPTION_BYTES;
            for StandardAddon(addon) in members {
                for row in addon.descriptions() {
                    remaining -= measure_compact_json(&row, remaining).map_err(|()| {
                        capacity("addon descriptions", MAXIMUM_ADDON_DESCRIPTION_BYTES)
                    })?;
                }
            }
        }
        // The factory bound and uniqueness check span all roles. Only marker
        // identity and fragment namespaces are role-specific.
        for scope in [
            AddonScope::Service,
            AddonScope::Agent,
            AddonScope::Application,
            AddonScope::Client,
        ] {
            let mut builder = HostBuilder::without_paths("addon-validation");
            for StandardAddon(addon) in members {
                addon.register_bindings(&mut builder, scope)?;
            }
        }
        Ok(())
    }

    /// Enumerates bounded authoring descriptions without invoking factories.
    pub fn descriptions(&self) -> impl Iterator<Item = Description<'_>> {
        self.declarations().flat_map(Declaration::descriptions)
    }

    pub(crate) fn matches_plugins(&self, expected: &BTreeSet<String>) -> bool {
        self.declarations()
            .map(|addon| addon.factories.len())
            .sum::<usize>()
            == expected.len()
            && self
                .declarations()
                .flat_map(|addon| addon.factories.keys())
                .all(|name| expected.contains(name))
    }

    /// Registers one role into a still-mutable generic Host catalog.
    pub fn register_into(
        &self,
        builder: &mut HostBuilder,
        scope: AddonScope,
    ) -> rsi_host::Result<()> {
        for addon in self.declarations() {
            addon.register_bindings(builder, scope)?;
            for factory in addon
                .factories
                .values()
                .filter(|factory| factory.scope == scope)
            {
                builder.register_factory(factory.resolved.clone())?;
            }
        }
        Ok(())
    }

    pub(crate) fn publish_domains(
        &self,
        plan: &mut ActivationPlan,
        source: DomainLookup<'_>,
    ) -> rsi_meta::Result<()> {
        for addon in self.declarations() {
            for export in &addon.exports {
                (export.publish)(plan, source)?;
            }
        }
        Ok(())
    }

    /// Combines one declaration with this frozen set, validating all identities.
    pub fn merged(&self, addon: StandardAddon) -> rsi_host::Result<Self> {
        Self::new(std::iter::once(addon).chain(self.0.members.iter().cloned()))
    }

    pub(crate) fn validate_platform(&self, platform: &str) -> rsi_host::Result<()> {
        for addon in self.declarations() {
            if !addon.platforms.is_empty() && !addon.platforms.contains(platform) {
                return Err(HostError::Bootstrap(format!(
                    "addon `{}` does not support `{platform}`",
                    addon.id
                )));
            }
        }
        Ok(())
    }

    pub(crate) fn agent_catalog(&self) -> rsi_host::Result<AgentContributionCatalog> {
        let mut catalog = AgentContributionCatalog::new(
            self.declarations()
                .flat_map(|addon| addon.factories.values())
                .filter(|factory| factory.scope == AddonScope::Agent)
                .map(|factory| factory.resolved.clone()),
        )
        .map_err(|error| HostError::Bootstrap(error.to_string()))?;
        for marker in self
            .declarations()
            .flat_map(|addon| &addon.markers)
            .filter(|marker| marker.scope == AddonScope::Agent)
        {
            (marker.register_agent)(&mut catalog)
                .map_err(|error| HostError::Bootstrap(error.to_string()))?;
        }
        for key in self
            .declarations()
            .flat_map(|addon| &addon.portable_isolations)
        {
            catalog
                .isolate_portable(key.clone())
                .map_err(|error| profile_error(&error))?;
        }
        Ok(catalog)
    }

    pub(crate) fn agent_isolation_markers(&self, lane: &str) -> Vec<String> {
        self.declarations()
            .flat_map(|addon| &addon.markers)
            .filter(|marker| marker.scope == AddonScope::Agent && marker.lane == lane)
            .map(|marker| marker.key.to_owned())
            .collect()
    }

    pub(crate) fn digest(&self) -> &str {
        self.0
            .digest
            .get_or_init(|| Self::declaration_digest(self.declarations()))
    }

    pub(crate) fn digest_with(&self, service: &StandardAddon) -> String {
        Self::declaration_digest(std::iter::once(service.0.as_ref()).chain(self.declarations()))
    }

    fn declaration_digest<'a>(addons: impl Iterator<Item = &'a Declaration>) -> String {
        rsi_counters::observe!(Fingerprinting);
        rsi_counters::observe!(Hashing);
        let mut digest = Sha256::new();
        digest.update(b"rsi.standard.addons.v3");
        let mut encoded = Vec::new();
        for addon in addons {
            component(&mut digest, b"addon-id");
            component(&mut digest, addon.id.as_bytes());
            component(&mut digest, b"platforms");
            component(&mut digest, &(addon.platforms.len() as u64).to_le_bytes());
            for platform in &addon.platforms {
                component(&mut digest, platform.as_bytes());
            }
            for description in addon.descriptions() {
                component(&mut digest, b"factory");
                component(&mut digest, description.plugin.as_bytes());
                component(&mut digest, description.scope.digest_tag());
                let (kind, source) = match description.identity {
                    FactoryIdentity::Linked { revision, .. } => (b"linked", revision),
                    FactoryIdentity::Native { sha256, .. } => (b"native", sha256),
                };
                component(&mut digest, kind);
                component(&mut digest, source.as_bytes());
                component(&mut digest, description.update_mode.as_bytes());
                component(&mut digest, description.summary.as_bytes());
                encoded.clear();
                if let Some(schema) = description.configuration_schema {
                    rsi_counters::observe!(Serialization);
                    serde_json::to_writer(&mut encoded, schema)
                        .expect("bounded factory schema serializes into memory");
                }
                component(&mut digest, &encoded);
            }
            for marker in &addon.markers {
                component(&mut digest, b"marker");
                component(&mut digest, marker.scope.digest_tag());
                component(
                    &mut digest,
                    if marker.generation_isolated {
                        b"local-generation-isolated"
                    } else {
                        marker.lane.as_bytes()
                    },
                );
                component(&mut digest, marker.key.as_bytes());
            }
            for (scope, fragment) in &addon.fragments {
                component(&mut digest, b"fragment");
                component(&mut digest, scope.digest_tag());
                fragment.hash_source(&mut digest);
            }
            component(&mut digest, b"agent-portable-isolations");
            component(
                &mut digest,
                &(addon.portable_isolations.len() as u64).to_le_bytes(),
            );
            for key in &addon.portable_isolations {
                component(&mut digest, key.as_bytes());
            }
            for export in &addon.exports {
                component(&mut digest, b"export-domain");
                component(&mut digest, export.key.as_bytes());
            }
            component(&mut digest, b"addon-end");
        }
        hex::encode(digest.finalize())
    }

    pub(crate) fn validate_application_only(&self) -> rsi_host::Result<()> {
        for addon in self.declarations() {
            if addon
                .factories
                .values()
                .any(|factory| factory.scope != AddonScope::Application)
                || addon
                    .markers
                    .iter()
                    .any(|marker| marker.scope != AddonScope::Application)
                || addon
                    .fragments
                    .iter()
                    .any(|(scope, _)| *scope != AddonScope::Application)
                || !addon.portable_isolations.is_empty()
                || !addon.exports.is_empty()
            {
                return Err(HostError::Bootstrap("Application extras must contain only Application declarations and no domain exports".into()));
            }
        }
        Ok(())
    }

    /// Combines two frozen sets, rejecting duplicate identities.
    pub fn merged_set(&self, other: &Self) -> rsi_host::Result<Self> {
        Self::new(self.0.members.iter().chain(other.0.members.iter()).cloned())
    }
}

fn component(digest: &mut Sha256, bytes: &[u8]) {
    digest.update((bytes.len() as u64).to_le_bytes());
    digest.update(bytes);
}

fn default_description_ceiling(limits: &HostLimits) -> usize {
    // Addon, plugin twice, and revision or digest, each at worst six JSON
    // bytes per input byte, plus the fixed fields.
    4 * 6 * limits.maximum_identifier_bytes + 256
}

fn identifier(kind: &'static str, value: &str) -> rsi_host::Result<()> {
    let maximum = HostLimits::default().maximum_identifier_bytes;
    if value.is_empty() || value.len() > maximum {
        return Err(HostError::InvalidIdentifier { kind, maximum });
    }
    Ok(())
}

fn capacity(resource: &'static str, maximum: usize) -> HostError {
    HostError::CapacityExceeded { resource, maximum }
}

fn validate_schema_depth(schema: &Value) -> rsi_host::Result<()> {
    fn walk(value: &Value, depth: usize, nodes: &mut usize) -> rsi_host::Result<()> {
        if depth > MAXIMUM_ADDON_SCHEMA_DEPTH {
            return Err(capacity("addon schema depth", MAXIMUM_ADDON_SCHEMA_DEPTH));
        }
        *nodes += 1;
        if *nodes > MAXIMUM_FACTORY_DESCRIPTION_BYTES {
            return Err(capacity(
                "addon schema nodes",
                MAXIMUM_FACTORY_DESCRIPTION_BYTES,
            ));
        }
        match value {
            Value::Array(values) => {
                for item in values {
                    walk(item, depth + 1, nodes)?;
                }
            }
            Value::Object(values) => {
                for item in values.values() {
                    walk(item, depth + 1, nodes)?;
                }
            }
            _ => {}
        }
        Ok(())
    }
    let mut nodes = 0_usize;
    walk(schema, 0, &mut nodes)
}

pub(crate) fn measure_compact_json(
    value: &impl Serialize,
    maximum: usize,
) -> std::result::Result<usize, ()> {
    struct CountingSink {
        len: usize,
        maximum: usize,
    }
    impl std::io::Write for CountingSink {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            let next = self.len.checked_add(buf.len()).ok_or_else(|| {
                std::io::Error::new(std::io::ErrorKind::InvalidInput, "json limit exceeded")
            })?;
            if next > self.maximum {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::InvalidInput,
                    "json limit exceeded",
                ));
            }
            self.len = next;
            Ok(buf.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    rsi_counters::observe!(Serialization);
    rsi_counters::observe!(Counting);
    rsi_counters::observe!(Budgets);
    let mut sink = CountingSink { len: 0, maximum };
    serde_json::to_writer(&mut sink, value).map_err(|_| ())?;
    Ok(sink.len)
}

impl AddonScope {
    // Scope tags use the same spelling as public declarations.
    fn digest_tag(self) -> &'static [u8] {
        match self {
            Self::Service => b"\"service\"",
            Self::Agent => b"\"agent\"",
            Self::Application => b"\"application\"",
            Self::Client => b"\"client\"",
        }
    }
}

fn profile_error(error: &rsi_meta_profile::ProfileError) -> HostError {
    HostError::Bootstrap(error.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    struct FixtureLocal;
    impl LocalContract for FixtureLocal {
        const KEY: &'static str = "fixture.local";
        type Service = ();
    }

    #[test]
    fn all_scope_tags_match_their_serialized_identity() {
        for scope in [
            AddonScope::Service,
            AddonScope::Agent,
            AddonScope::Application,
            AddonScope::Client,
        ] {
            assert_eq!(scope.digest_tag(), serde_json::to_vec(&scope).unwrap());
        }
    }

    #[test]
    fn factory_identity_includes_provenance_behavior_and_metadata() {
        let digest = |scope, identity, mode, summary: &str, schema| {
            let mut addon = StandardAddonBuilder::new("fixture");
            addon
                .register_resolved(
                    scope,
                    ResolvedFactory::new(identity, mode, Arc::new(rsi_tools::PortableToolsFactory)),
                )
                .unwrap();
            addon.describe_factory("plugin", summary, schema).unwrap();
            StandardAddonSet::new([addon.build().unwrap()])
                .unwrap()
                .digest()
                .to_owned()
        };
        let revision = "c".repeat(64);
        let linked = || FactoryIdentity::linked("plugin", revision.as_str());
        let scope = AddonScope::Service;
        let mode = UpdateMode::Replayable;
        let base = digest(scope, linked(), mode, "", None);
        assert_ne!(base, digest(AddonScope::Agent, linked(), mode, "", None));
        assert_ne!(
            base,
            digest(
                scope,
                FactoryIdentity::native("plugin", revision.as_str()),
                mode,
                "",
                None
            )
        );
        assert_ne!(
            base,
            digest(
                scope,
                FactoryIdentity::linked("plugin", "next"),
                mode,
                "",
                None
            )
        );
        assert_ne!(
            base,
            digest(scope, linked(), UpdateMode::RestartRequired, "", None)
        );
        assert_ne!(base, digest(scope, linked(), mode, "summary", None));
        assert_ne!(base, digest(scope, linked(), mode, "", Some(Value::Null)));
        assert_ne!(
            digest(scope, linked(), mode, "", Some(Value::Bool(true))),
            digest(scope, linked(), mode, "", Some(Value::Bool(false)))
        );
    }

    #[test]
    fn catalog_identity_binds_fragment_order_scope_and_source() {
        fn identity(scope: AddonScope, value: u64, order: [&str; 2]) -> String {
            let mut addon = StandardAddonBuilder::new("fixture");
            for id in order {
                let entry = rsi_host::ProfileEntry::new(id, "plugin", Value::from(value));
                addon
                    .register_fragment_at(scope, ProfileFragment::new(id, [entry]))
                    .unwrap();
            }
            StandardAddonSet::new([addon.build().unwrap()])
                .unwrap()
                .digest()
                .to_owned()
        }
        let base = identity(AddonScope::Service, 1, ["one", "two"]);
        assert_eq!(base, identity(AddonScope::Service, 1, ["one", "two"]));
        assert_ne!(base, identity(AddonScope::Client, 1, ["one", "two"]));
        assert_ne!(base, identity(AddonScope::Service, 1, ["two", "one"]));
        assert_ne!(base, identity(AddonScope::Service, 2, ["one", "two"]));
    }

    #[test]
    fn merged_declarations_apply_distinct_portable_and_role_limits_without_activation() {
        use rsi_agent_composition::{MAXIMUM_CATALOG_FACTORIES, MAXIMUM_CATALOG_MARKERS};
        let host = HostLimits::default();
        // A registry admitted by the standard Host must fit the Agent lanes.
        assert!(host.maximum_factories <= MAXIMUM_CATALOG_FACTORIES);
        assert!(host.maximum_local_contracts <= MAXIMUM_CATALOG_MARKERS);
        assert!(host.maximum_local_events <= MAXIMUM_CATALOG_MARKERS);
        assert!(host.maximum_identifier_bytes <= host.profile.maximum_identifier_bytes);
        let mut first = StandardAddonBuilder::new("first");
        for i in 0..MAXIMUM_CATALOG_MARKERS {
            first.isolate_agent_portable(format!("key.{i}")).unwrap();
        }
        first
            .register_fragment(ProfileFragment::new("fragment", []))
            .unwrap();
        let first = first.build().unwrap();
        let mut repeated = StandardAddonBuilder::new("repeated");
        repeated.isolate_agent_portable("key.0").unwrap();
        repeated
            .register_fragment_at(AddonScope::Client, ProfileFragment::new("fragment", []))
            .unwrap();
        let valid = StandardAddonSet::new([first.clone(), repeated.build().unwrap()]).unwrap();
        valid.agent_catalog().unwrap();

        let mut over = StandardAddonBuilder::new("over");
        over.isolate_agent_portable("key.extra").unwrap();
        assert!(valid.merged(over.build().unwrap()).is_err());

        let mut collision = StandardAddonBuilder::new("collision");
        collision
            .register_fragment(ProfileFragment::new("fragment", []))
            .unwrap();
        assert!(matches!(
            StandardAddonSet::new([first, collision.build().unwrap()]),
            Err(HostError::DuplicateFragment { .. })
        ));
    }

    #[test]
    fn default_description_ceiling_covers_fully_escaped_host_identifiers() {
        let id = "\0".repeat(HostLimits::default().maximum_identifier_bytes);
        let mut builder = StandardAddonBuilder::new(&id);
        builder
            .register_factory(
                AddonScope::Application,
                id.as_str(),
                id.as_str(),
                UpdateMode::RestartRequired,
                Arc::new(rsi_tools::PortableToolsFactory),
            )
            .unwrap();
        let set = StandardAddonSet::new([builder.build().unwrap()]).unwrap();
        let description = set.descriptions().next().unwrap();
        let bound = default_description_ceiling(&HostLimits::default());
        assert!(bound <= MAXIMUM_FACTORY_DESCRIPTION_BYTES);
        assert!(serde_json::to_vec(&description).unwrap().len() <= bound);
    }

    #[test]
    fn metadata_at_the_aggregate_limit_is_accepted_but_one_extra_byte_is_not() {
        let make = |extra: usize| {
            let mut builder = StandardAddonBuilder::new("aggregate");
            let count = MAXIMUM_ADDON_DESCRIPTION_BYTES / MAXIMUM_FACTORY_DESCRIPTION_BYTES;
            for i in 0..=count {
                builder
                    .register_linked(
                        format!("p{i:03}"),
                        "1",
                        UpdateMode::Replayable,
                        Arc::new(rsi_tools::PortableToolsFactory),
                    )
                    .unwrap();
            }
            let blank = serde_json::to_vec(&builder.addon.descriptions().next().unwrap())
                .unwrap()
                .len();
            let full = "x".repeat(MAXIMUM_FACTORY_DESCRIPTION_BYTES - blank);
            // Leave room in the first row for one ordinary, undescribed factory.
            for i in 0..count {
                let summary = if i == 0 {
                    &full[blank - extra..]
                } else {
                    &full
                };
                builder
                    .describe_factory(&format!("p{i:03}"), summary, None)
                    .unwrap();
            }
            builder.build()
        };
        make(0).unwrap();
        assert!(matches!(
            make(1),
            Err(HostError::CapacityExceeded {
                resource: "addon descriptions",
                ..
            })
        ));
    }

    #[test]
    fn descriptions_borrow_the_addon_name_across_scopes() {
        let mut builder = StandardAddonBuilder::new("fixture.owner");
        for (scope, id) in [
            (AddonScope::Service, "service"),
            (AddonScope::Agent, "agent"),
        ] {
            builder
                .register_factory(
                    scope,
                    id,
                    "v1",
                    UpdateMode::Replayable,
                    Arc::new(rsi_tools::PortableToolsFactory),
                )
                .unwrap();
        }
        let set = StandardAddonSet::new([builder.build().unwrap()]).unwrap();
        let mut entries = set.descriptions();
        let first = entries.next().unwrap();
        let second = entries.next().unwrap();
        assert_eq!(first.addon.as_ptr(), second.addon.as_ptr());
    }

    #[test]
    fn frozen_clones_share_identity_and_extensions_borrow_exact_descriptions() {
        let mut builder = StandardAddonBuilder::new("fixture.catalog");
        builder
            .register_linked(
                "fixture.plugin",
                "1",
                UpdateMode::Replayable,
                Arc::new(rsi_tools::PortableToolsFactory),
            )
            .unwrap()
            .describe_factory(
                "fixture.plugin",
                "工具 \"search\"\n",
                Some(serde_json::json!({ "enum": ["a", "b"] })),
            )
            .unwrap();
        let set = StandardAddonSet::new([builder.build().unwrap()]).unwrap();
        let clone = set.clone();
        assert!(std::ptr::eq(set.digest(), clone.digest()));

        let extended = clone
            .merged(StandardAddonBuilder::new("fixture.extra").build().unwrap())
            .unwrap();
        let factory = &set.declarations().next().unwrap().factories["fixture.plugin"];
        let description = set.descriptions().next().unwrap();
        assert!(std::ptr::eq(
            description.identity,
            factory.resolved.identity()
        ));
        assert!(std::ptr::eq(
            description.identity,
            extended.descriptions().next().unwrap().identity
        ));
        assert_eq!(
            serde_json::to_vec(&description).unwrap(),
            serde_json::to_vec(&description.into_owned()).unwrap()
        );
        assert_ne!(extended.digest(), set.digest());
    }

    #[test]
    fn service_identity_keeps_the_exact_order_of_the_linked_catalog() {
        let linked = StandardAddonSet::new([
            StandardAddonBuilder::new("linked.first").build().unwrap(),
            StandardAddonBuilder::new("linked.second").build().unwrap(),
        ])
        .unwrap();
        let service = StandardAddonBuilder::new("fixture.service")
            .build()
            .unwrap();
        let identity = linked.digest_with(&service);
        assert_eq!(identity, linked.merged(service).unwrap().digest());
    }

    #[test]
    fn isolation_changes_only_the_opted_in_marker_digest() {
        let mut shared = StandardAddonBuilder::new("test.isolation");
        shared
            .register_local_contract_at::<FixtureLocal>(AddonScope::Agent)
            .unwrap();
        let shared = StandardAddonSet::new([shared.build().unwrap()])
            .unwrap()
            .digest()
            .to_owned();
        // v3 shared-marker encoding: marker / scope / lane / key, with no
        // isolation field. Review changes to this persisted identity explicitly.
        assert_eq!(
            shared,
            "b000bf9895c6db0c36536238addb06fa7378c8e136ab8204cfe3c2afa228d19a"
        );
        let mut isolated = StandardAddonBuilder::new("test.isolation");
        isolated.isolate_agent_local::<FixtureLocal>().unwrap();
        let isolated = StandardAddonSet::new([isolated.build().unwrap()])
            .unwrap()
            .digest()
            .to_owned();
        assert_ne!(isolated, shared);
    }
}
