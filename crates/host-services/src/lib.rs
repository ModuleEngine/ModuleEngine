//! Optional native host services, independent of renderers and game packages.
use module_engine_core::{
    CapabilityFact, CapabilityKind, CapabilityMetadata, GameEvent, GameProject, HostServiceRequest,
};
use serde_json::Value;
use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
    sync::{Arc, atomic::AtomicBool},
};

#[cfg(feature = "audio")]
mod audio;
#[cfg(feature = "audio")]
mod audio_codec;
#[cfg(feature = "audio")]
mod audio_output;
#[cfg(feature = "audio")]
mod wav;
#[cfg(feature = "audio")]
pub use audio::{WAV_PLAYBACK_SUPPORTED, install_audio};
#[cfg(feature = "audio")]
pub use audio_codec::validate_audio_bytes;
#[cfg(not(feature = "audio"))]
pub const WAV_PLAYBACK_SUPPORTED: bool = false;
#[cfg(not(feature = "audio"))]
pub fn validate_audio_bytes(_extension: &str, _bytes: &[u8]) -> Result<(), String> {
    Err("Importing audio requires an Editor built with --features audio".into())
}
#[cfg(feature = "persistence")]
mod persistence;
#[cfg(feature = "persistence")]
pub use persistence::{InvalidSavePolicy, PersistenceConfig, install_persistence_at};

mod manifest;
pub use manifest::*;

pub struct HostServiceContext<'a> {
    pub asset_root: &'a Path,
    /// Checked portable asset IDs. A service resolves only references it uses.
    pub asset_paths: &'a BTreeMap<String, String>,
    /// Application-owned validation and resolution within the asset root.
    pub resolve_relative: fn(&Path, &str) -> Result<PathBuf, String>,
    /// A host/actor may retire all its services with one nonblocking store.
    pub retired: Arc<AtomicBool>,
}

impl HostServiceContext<'_> {
    pub fn resolve_asset(&self, reference: &str) -> Result<PathBuf, String> {
        let relative = if let Some(id) = reference.strip_prefix("asset://") {
            self.asset_paths
                .get(id)
                .ok_or_else(|| format!("Unknown asset '{id}'"))?
                .as_str()
        } else {
            reference
        };
        (self.resolve_relative)(self.asset_root, relative)
    }
}

/// Additional opt-in history captured at the same instant as the live fields.
/// Preserve the typed rows until a report actually asks to serialize them.
#[derive(Clone, Default)]
pub struct ServiceHistory {
    #[cfg(feature = "persistence")]
    saves: BTreeMap<String, persistence::SaveHistory>,
}

impl ServiceHistory {
    pub fn include_in(&self, diagnostics: &mut Value) {
        #[cfg(feature = "persistence")]
        for (id, history) in &self.saves {
            if let Some(status) = diagnostics.get_mut(id) {
                history.include_in(status);
            }
        }
        #[cfg(not(feature = "persistence"))]
        let _ = diagnostics;
    }
}

pub trait HostService: Send {
    /// Opaque, source-owned data offered only when constructing a new session.
    /// Services must not mutate the authored project or restore executor state.
    fn initial_module_data(&self) -> BTreeMap<String, Value> {
        BTreeMap::new()
    }
    /// Called before a whole-world restart. A launch-only contribution stays
    /// launch-only. A profile owner can supply confirmed state or refuse a
    /// restart that would discard an unconfirmed revision.
    fn restart_module_data(&self) -> Result<BTreeMap<String, Value>, String> {
        Ok(BTreeMap::new())
    }
    /// Prepare optional external resources before an interactive session starts.
    /// A service can record a failure in its diagnostics and retry on demand.
    fn prepare_for_play(&mut self) {}
    fn consume(&mut self, events: &[GameEvent]) -> Result<(), String>;
    /// Explicit opt-in before effects. Preferences remain a separate owner.
    fn enable_background_writes(&mut self) -> Result<(), String> {
        Ok(())
    }
    fn set_persistence_tracing(&mut self, _enabled: bool) {}
    fn background_writes_enabled(&self) -> bool {
        false
    }
    /// A final save can fail even without a background queue. A shell must
    /// pause this owner and check its latest result before normal shutdown.
    fn requires_save_confirmation(&self) -> bool {
        self.background_writes_enabled()
    }
    /// Collect completions without waiting for disk IO.
    fn poll(&mut self) -> Result<(), String> {
        Ok(())
    }
    fn has_pending_effects(&self) -> bool {
        false
    }
    fn has_unsaved_effects(&self) -> bool {
        false
    }
    /// Explicit retry of the current unconfirmed state; never an idle effect.
    fn retry_pending(&mut self) -> Result<(), String> {
        Ok(())
    }
    /// Bounded receipt lookup. Missing receipts never imply successful IO.
    fn effect_result(&self, _session: u64, _ticket: u64) -> Value {
        serde_json::json!({"status":"unknown"})
    }
    fn acknowledge_effect(&mut self, _session: u64, _ticket: u64) -> bool {
        false
    }
    fn reset(&mut self) -> Result<(), String>;
    /// Disable external effects while retaining already loaded resources and
    /// logical diagnostics. Enabling never creates an omitted service.
    fn set_enabled(&mut self, enabled: bool);
    fn stop(&mut self);
    fn diagnostics(&self) -> Value;
    /// Keep the existing diagnostics by default for all non-tracing services.
    fn frame_diagnostics(&self, _id: &str, _history: &mut ServiceHistory) -> Value {
        self.diagnostics()
    }
}

type Factory = Arc<
    dyn for<'a> Fn(
            &HostServiceRequest,
            &HostServiceContext<'a>,
        ) -> Result<Box<dyn HostService>, String>
        + Send
        + Sync,
>;

#[derive(Clone, Default)]
pub struct HostServiceRegistry {
    factories: BTreeMap<String, Factory>,
    descriptions: BTreeMap<String, (CapabilityMetadata, CapabilityFact)>,
    manifests: BTreeMap<&'static str, HostServiceManifest>,
    aliases: BTreeMap<&'static str, &'static str>,
    slots: BTreeMap<&'static str, &'static str>,
    // Only a dedicated application-selected registry can open a gameplay
    // service without a renderer. Registering a factory is not an opt-in.
    headless_gameplay: Option<&'static str>,
}
impl HostServiceRegistry {
    pub fn new() -> Self {
        Self::default()
    }
    pub fn register<F>(&mut self, id: impl Into<String>, factory: F) -> Result<(), String>
    where
        F: for<'a> Fn(
                &HostServiceRequest,
                &HostServiceContext<'a>,
            ) -> Result<Box<dyn HostService>, String>
            + Send
            + Sync
            + 'static,
    {
        let id = id.into();
        if id.trim().is_empty() || self.contains(&id) {
            return Err("Host service needs a unique nonempty factory ID".into());
        }
        self.factories.insert(id, Arc::new(factory));
        Ok(())
    }
    pub fn register_manifest<F>(
        &mut self,
        manifest: HostServiceManifest,
        metadata: CapabilityMetadata,
        availability: CapabilityFact,
        factory: F,
    ) -> Result<(), String>
    where
        F: for<'a> Fn(
                &HostServiceRequest,
                &HostServiceContext<'a>,
            ) -> Result<Box<dyn HostService>, String>
            + Send
            + Sync
            + 'static,
    {
        metadata.validate()?;
        manifest
            .module_manifest(metadata.owner)
            .and_then(|module| module.validate())
            .map_err(|error| format!("Host service '{}': {error}", manifest.id))?;
        let mut ids = BTreeSet::new();
        if metadata.kind != CapabilityKind::Service
            || manifest
                .ids()
                .any(|id| id.trim().is_empty() || self.contains(id) || !ids.insert(id))
            || manifest
                .dependencies
                .iter()
                .any(|id| id.trim().is_empty() || manifest.matches(id))
            || manifest
                .slot
                .is_some_and(|slot| self.slots.contains_key(slot))
        {
            return Err(format!(
                "Invalid or conflicting host service manifest '{}'",
                manifest.id
            ));
        }
        self.register(manifest.id, factory)?;
        self.descriptions
            .insert(manifest.id.into(), (metadata, availability));
        self.manifests.insert(manifest.id, manifest);
        for alias in manifest.aliases {
            self.aliases.insert(alias, manifest.id);
        }
        if let Some(slot) = manifest.slot {
            self.slots.insert(slot, manifest.id);
        }
        Ok(())
    }

    pub fn canonical_id<'a>(&self, id: &'a str) -> &'a str {
        self.aliases.get(id).copied().unwrap_or(id)
    }

    pub fn contains(&self, id: &str) -> bool {
        self.factories.contains_key(self.canonical_id(id))
    }

    pub fn provider(&self, slot: &str) -> Option<&'static str> {
        self.slots.get(slot).copied()
    }

    pub fn preferences_request(
        &self,
        game: &GameProject,
    ) -> Result<Option<HostServiceRequest>, String> {
        let Some(config) = &game.player_preferences else {
            return Ok(None);
        };
        let provider = self
            .provider(PREFERENCES_STORAGE_SLOT)
            .ok_or_else(|| format!("Input 'player_preferences' requires an installed {PREFERENCES_STORAGE_SLOT} provider"))?;
        config.service_request(provider).map(Some).map_err(|error| {
            format!("Input 'player_preferences' ({PREFERENCES_STORAGE_SLOT}): {error}")
        })
    }

    fn requested_ids<'a>(
        &self,
        requests: &'a [HostServiceRequest],
    ) -> Result<BTreeSet<&'a str>, String> {
        let mut ids = BTreeSet::new();
        for request in requests {
            if request.id.trim().is_empty() || !ids.insert(self.canonical_id(&request.id)) {
                return Err("Host service requests need unique nonempty IDs".into());
            }
        }
        Ok(ids)
    }
    pub fn describe_service(
        &mut self,
        id: &str,
        metadata: module_engine_core::CapabilityMetadata,
        availability: module_engine_core::CapabilityFact,
    ) -> Result<(), String> {
        metadata.validate()?;
        if !self.contains(id) || metadata.kind != module_engine_core::CapabilityKind::Service {
            return Err(format!(
                "Service metadata needs an installed service factory '{id}'"
            ));
        }
        let id = self.canonical_id(id).to_owned();
        let description = (metadata, availability);
        if self
            .descriptions
            .get(&id)
            .is_some_and(|old| old != &description)
        {
            return Err(format!("Conflicting service metadata for '{id}'"));
        }
        self.descriptions.insert(id, description);
        Ok(())
    }
    /// Inspect factories and explicit authored requests without constructing a
    /// service, resolving assets, creating a state root or opening a device.
    pub fn capability_inventory(
        &self,
        requests: &Result<Vec<HostServiceRequest>, String>,
    ) -> module_engine_core::CapabilityInventory {
        use module_engine_core::*;
        let mut inventory = CapabilityInventory::default();
        let selected = requests
            .as_ref()
            .map_err(Clone::clone)
            .and_then(|requests| {
                self.requested_ids(requests)?;
                Ok(requests
                    .iter()
                    .map(|request| request.id.clone())
                    .collect::<BTreeSet<_>>())
            });
        if let Err(error) = &selected {
            inventory.diagnostics.push(error.clone());
        }
        let mut ids: BTreeSet<_> = self.factories.keys().cloned().collect();
        if let Ok(selected) = &selected {
            for id in selected {
                ids.remove(self.canonical_id(id));
                ids.insert(id.clone());
            }
        }
        for id in ids {
            let canonical = self.canonical_id(&id);
            let installed = self.factories.contains_key(canonical);
            let manifest = self.manifests.get(canonical);
            if !installed {
                inventory
                    .diagnostics
                    .push(format!("Requested host service '{id}' is not installed"));
            }
            let (metadata, available) =
                self.descriptions
                    .get(canonical)
                    .cloned()
                    .unwrap_or_else(|| {
                        (
                            CapabilityMetadata::unknown(
                                &id,
                                "Native service purpose/support not described by its source",
                                CapabilityKind::Service,
                            ),
                            if installed {
                                CapabilityFact::unknown(
                                    "Factory exists; platform/configuration support not described",
                                )
                            } else {
                                CapabilityFact::known(
                                    false,
                                    "Requested service factory is not installed",
                                )
                            },
                        )
                    });
            inventory.records.push(CapabilityRecord {
                participation: match &selected {
                    Ok(selected) => CapabilityFact::known(
                        selected.contains(&id),
                        "Explicit authored host-service requests; not a running service",
                    ),
                    Err(error) => CapabilityFact::unknown(error),
                },
                id,
                metadata,
                installed,
                available,
                version: manifest.map(|service| service.version.into()),
                dependencies: manifest
                    .into_iter()
                    .flat_map(|service| service.dependencies)
                    .map(|id| CapabilityDependency {
                        kind: CapabilityDependencyKind::Service,
                        id: (*id).into(),
                    })
                    .collect(),
                provided_components: BTreeSet::new(),
                consumed_components: BTreeSet::new(),
            });
        }
        inventory
    }
    /// Ordinary headless builds perform validation only. A selected service
    /// must still be requested by the game. Never fall back to other effects.
    pub fn build_headless_gameplay(
        &self,
        requests: &[HostServiceRequest],
        context: &HostServiceContext<'_>,
        enabled: bool,
    ) -> Result<HostServices, String> {
        let Some(selected) = self.headless_gameplay.filter(|_| enabled) else {
            return self.build(requests, context, false);
        };
        self.requested_ids(requests)?;
        let request = requests
            .iter()
            .find(|request| self.canonical_id(&request.id) == selected)
            .ok_or_else(|| {
                format!("Headless gameplay requires an explicit '{selected}' request")
            })?;
        self.build(std::slice::from_ref(request), context, true)
    }

    pub fn build(
        &self,
        requests: &[HostServiceRequest],
        context: &HostServiceContext<'_>,
        enabled: bool,
    ) -> Result<HostServices, String> {
        let ids = self.requested_ids(requests)?;
        let mut services = HostServices {
            services: BTreeMap::new(),
            slots: BTreeMap::new(),
            enabled,
        };
        // In particular, do not look up optional factories, resolve assets,
        // read WAVs, or create endpoint owners for a disabled host.
        if !enabled {
            return Ok(services);
        }
        for request in requests {
            let id = self.canonical_id(&request.id);
            if !self.factories.contains_key(id) {
                return Err(format!("Host service '{}' is not installed", request.id));
            }
            if let Some(manifest) = self.manifests.get(id) {
                for dependency in manifest.dependencies {
                    if !self.contains(dependency) || !ids.contains(self.canonical_id(dependency)) {
                        return Err(format!(
                            "Host service '{}' requires an explicit request for '{dependency}'",
                            request.id
                        ));
                    }
                }
            }
        }
        for request in requests {
            let id = self.canonical_id(&request.id);
            let mut service = self.factories[id](request, context)
                .map_err(|error| format!("Host service '{}': {error}", request.id))?;
            service.set_enabled(true);
            services.services.insert(request.id.clone(), service);
            if let Some(slot) = self.manifests.get(id).and_then(|manifest| manifest.slot) {
                services.slots.insert(slot, request.id.clone());
            }
        }
        Ok(services)
    }
}

/// Source descriptions are independent of native factory construction.
pub fn audio_capability_metadata() -> module_engine_core::CapabilityMetadata {
    use module_engine_core::*;
    CapabilityMetadata::new("Audio playback service", "Play explicitly requested audio cues through Kira with looping music, mix buses, fades and spatial tracks. Games own event and cue bindings.", CapabilityOwner::Engine, CapabilityKind::Service, env!("CARGO_PKG_NAME"))
        .configured_by([CapabilityConfiguration::NativeSource])
}
pub fn persistence_capability_metadata() -> module_engine_core::CapabilityMetadata {
    use module_engine_core::*;
    CapabilityMetadata::new("Versioned JSON storage service", "Read and atomically publish explicitly requested namespaced game saves; games own payloads, progress and recovery policy.", CapabilityOwner::Engine, CapabilityKind::Service, env!("CARGO_PKG_NAME"))
        .configured_by([CapabilityConfiguration::NativeSource])
}

#[cfg(test)]
mod capability_tests {
    use super::*;
    use module_engine_core::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[test]
    fn inspection_never_constructs_factories_and_distinguishes_request_failure_from_empty() {
        let called = Arc::new(AtomicUsize::new(0));
        let counter = called.clone();
        let mut registry = HostServiceRegistry::new();
        registry
            .register("fixture.service", move |_, _| {
                counter.fetch_add(1, Ordering::SeqCst);
                Err("Inventory must never construct this service".into())
            })
            .unwrap();
        registry
            .describe_service(
                "fixture.service",
                CapabilityMetadata::new(
                    "Fixture service",
                    "A source-owned service",
                    CapabilityOwner::Engine,
                    CapabilityKind::Service,
                    "fixture",
                ),
                CapabilityFact::known(true, "Fixture implementation; no device probe"),
            )
            .unwrap();
        let empty = registry.capability_inventory(&Ok(vec![]));
        assert_eq!(empty.records[0].participation.value, Some(false));
        let requests = Ok(vec![HostServiceRequest {
            id: "fixture.service".into(),
            config: Value::Null,
            asset_references: BTreeSet::from(["not-resolved".into()]),
        }]);
        let selected = registry.capability_inventory(&requests);
        assert_eq!(selected.records[0].participation.value, Some(true));
        assert_eq!(selected, registry.capability_inventory(&requests));
        let unknown = registry.capability_inventory(&Err("Source request discovery failed".into()));
        assert_eq!(unknown.records[0].participation.value, None);
        assert!(!unknown.diagnostics.is_empty());
        assert_eq!(called.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn manifest_aliases_dependencies_and_slot_use_the_same_factory() {
        const STORAGE: HostServiceManifest = HostServiceManifest {
            id: "fixture.storage",
            version: "1.2.0",
            aliases: &["fixture.old-storage"],
            dependencies: &["fixture.prerequisite"],
            slot: Some(PREFERENCES_STORAGE_SLOT),
        };
        let mut registry = HostServiceRegistry::new();
        let calls = Arc::new(AtomicUsize::new(0));
        let inspect = calls.clone();
        registry
            .register_manifest(
                STORAGE,
                persistence_capability_metadata(),
                CapabilityFact::known(true, "Test storage provider"),
                move |request, _| {
                    assert_eq!(request.id, "fixture.old-storage");
                    inspect.fetch_add(1, Ordering::SeqCst);
                    Ok(Box::new(super::tests::SeedService))
                },
            )
            .unwrap();
        assert_eq!(
            registry.provider(PREFERENCES_STORAGE_SLOT),
            Some(STORAGE.id)
        );
        assert!(
            registry
                .register_manifest(
                    HostServiceManifest {
                        id: "fixture.conflict",
                        aliases: &[],
                        ..STORAGE
                    },
                    persistence_capability_metadata(),
                    CapabilityFact::known(true, "Conflicting slot"),
                    |_, _| unreachable!(),
                )
                .is_err()
        );
        assert!(!registry.contains("fixture.conflict"));
        let invalid = HostServiceManifest {
            id: "fixture.invalid",
            aliases: &[],
            slot: Some("preferences.storage@0"),
            ..STORAGE
        };
        let error = registry
            .register_manifest(
                invalid,
                persistence_capability_metadata(),
                CapabilityFact::known(true, "Invalid fixture slot"),
                |_, _| unreachable!(),
            )
            .unwrap_err();
        assert!(error.contains("Invalid contract major in 'preferences.storage@0'"));
        assert!(!registry.contains(invalid.id));
        assert_eq!(
            registry.provider(PREFERENCES_STORAGE_SLOT),
            Some(STORAGE.id)
        );
        let mut game = GameProject::empty();
        game.player_preferences = Some(PlayerPreferencesConfig {
            namespace: "fixture".into(),
        });
        let mut request = registry.preferences_request(&game).unwrap().unwrap();
        assert_eq!(request.id, STORAGE.id);
        request.id = STORAGE.aliases[0].into();
        let inventory = registry.capability_inventory(&Ok(vec![request.clone()]));
        assert_eq!(inventory.records.len(), 1);
        assert_eq!(inventory.records[0].id, request.id);
        assert_eq!(
            inventory.records[0].version.as_deref(),
            Some(STORAGE.version)
        );
        assert_eq!(
            inventory.records[0].dependencies.iter().next().unwrap().id,
            STORAGE.dependencies[0]
        );

        let context = HostServiceContext {
            asset_root: Path::new("."),
            asset_paths: &BTreeMap::new(),
            resolve_relative: |_, _| unreachable!("Test storage does not resolve assets"),
            retired: Arc::default(),
        };
        let missing = registry
            .build(std::slice::from_ref(&request), &context, true)
            .err()
            .unwrap();
        assert!(missing.contains("requires an explicit request"));
        assert!(
            registry
                .build(std::slice::from_ref(&request), &context, false)
                .unwrap()
                .is_empty()
        );
        assert_eq!(calls.load(Ordering::SeqCst), 0);
        let canonical = registry.preferences_request(&game).unwrap().unwrap();
        assert!(
            registry
                .build(&[request.clone(), canonical], &context, true)
                .is_err()
        );
        registry
            .register("fixture.prerequisite", |_, _| {
                Ok(Box::new(super::tests::SeedService))
            })
            .unwrap();
        let prerequisite = HostServiceRequest {
            id: "fixture.prerequisite".into(),
            config: Value::Null,
            asset_references: BTreeSet::new(),
        };
        let active = registry
            .build(&[request, prerequisite], &context, true)
            .unwrap();
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        assert_eq!(
            active.slot_diagnostics(PREFERENCES_STORAGE_SLOT),
            Some(Value::Null)
        );
        assert_eq!(active.diagnostics()["fixture.old-storage"], Value::Null);
    }

    #[test]
    fn missing_and_duplicate_requests_and_undescribed_services_are_not_ready_claims() {
        let mut registry = HostServiceRegistry::new();
        registry
            .register("foreign", |_, _| Err("Never called".into()))
            .unwrap();
        let request = HostServiceRequest {
            id: "not.installed".into(),
            config: Value::Null,
            asset_references: BTreeSet::new(),
        };
        let inventory = registry.capability_inventory(&Ok(vec![request.clone()]));
        let missing = inventory
            .records
            .iter()
            .find(|r| r.id == request.id)
            .unwrap();
        assert!(!missing.installed);
        assert_eq!(missing.available.value, Some(false));
        assert_eq!(missing.participation.value, Some(true));
        assert!(!inventory.diagnostics.is_empty());
        let foreign = inventory
            .records
            .iter()
            .find(|r| r.id == "foreign")
            .unwrap();
        assert_eq!(foreign.metadata.owner, CapabilityOwner::Unknown);
        assert_eq!(foreign.available.value, None);
        let duplicate = registry.capability_inventory(&Ok(vec![request.clone(), request]));
        assert!(
            duplicate
                .records
                .iter()
                .all(|r| r.participation.value.is_none())
        );
        assert!(!duplicate.diagnostics.is_empty());
    }
}

#[derive(Default)]
pub struct HostServices {
    services: BTreeMap<String, Box<dyn HostService>>,
    slots: BTreeMap<&'static str, String>,
    enabled: bool,
}
impl HostServices {
    /// Reject conflicting service namespaces before publishing any bootstrap.
    pub fn initial_module_data(&self) -> Result<BTreeMap<String, Value>, String> {
        self.gather_module_data(|service| Ok(service.initial_module_data()))
    }
    pub fn restart_module_data(&self) -> Result<BTreeMap<String, Value>, String> {
        self.gather_module_data(|service| service.restart_module_data())
    }
    fn gather_module_data(
        &self,
        read: impl Fn(&dyn HostService) -> Result<BTreeMap<String, Value>, String>,
    ) -> Result<BTreeMap<String, Value>, String> {
        let mut result = BTreeMap::new();
        for (id, service) in &self.services {
            for (key, value) in
                read(service.as_ref()).map_err(|e| format!("Host service '{id}': {e}"))?
            {
                if key.trim().is_empty() || result.insert(key.clone(), value).is_some() {
                    return Err(format!(
                        "Host service '{id}' has an empty or duplicate bootstrap key '{key}'"
                    ));
                }
            }
        }
        Ok(result)
    }
    pub fn is_empty(&self) -> bool {
        self.services.is_empty()
    }
    pub fn len(&self) -> usize {
        self.services.len()
    }
    pub fn enabled(&self) -> bool {
        self.enabled
    }
    pub fn set_enabled(&mut self, enabled: bool) {
        for service in self.services.values_mut() {
            service.set_enabled(enabled);
        }
        self.enabled = enabled;
    }
    pub fn prepare_for_play(&mut self) {
        if self.enabled {
            for service in self.services.values_mut() {
                service.prepare_for_play();
            }
        }
    }
    pub fn consume(&mut self, events: &[GameEvent]) -> Result<(), String> {
        let mut errors = vec![];
        for (id, service) in &mut self.services {
            if let Err(error) = service.consume(events) {
                errors.push(format!("Host service '{id}': {error}"));
            }
        }
        if errors.is_empty() {
            Ok(())
        } else {
            Err(errors.join("; "))
        }
    }
    /// Select the mode before play. Never return a partially configured service set.
    /// Dropping the set stops all its services, including any that already opted in.
    pub fn with_background_writes(mut self) -> Result<Self, String> {
        for (id, service) in &mut self.services {
            service
                .enable_background_writes()
                .map_err(|error| format!("Host service '{id}': {error}"))?;
        }
        Ok(self)
    }
    pub fn set_persistence_tracing(&mut self, enabled: bool) {
        for service in self.services.values_mut() {
            service.set_persistence_tracing(enabled);
        }
    }
    pub fn background_writes_enabled(&self) -> bool {
        self.services
            .values()
            .any(|service| service.background_writes_enabled())
    }
    pub fn requires_save_confirmation(&self) -> bool {
        self.services
            .values()
            .any(|service| service.requires_save_confirmation())
    }
    pub fn poll(&mut self) -> Result<(), String> {
        let mut errors = Vec::new();
        for (id, service) in &mut self.services {
            if let Err(error) = service.poll() {
                errors.push(format!("Host service '{id}': {error}"));
            }
        }
        if errors.is_empty() {
            Ok(())
        } else {
            Err(errors.join("; "))
        }
    }
    pub fn has_pending_effects(&self) -> bool {
        self.services
            .values()
            .any(|service| service.has_pending_effects())
    }
    /// True while a requested effect remains unconfirmed. A synchronous
    /// failure can leave this true even with no work in flight. Inspect the
    /// service diagnostics separately for opening errors and recovery policy.
    pub fn has_unsaved_effects(&self) -> bool {
        self.services
            .values()
            .any(|service| service.has_unsaved_effects())
    }
    pub fn retry_pending(&mut self) -> Result<(), String> {
        let mut errors = Vec::new();
        for (id, service) in &mut self.services {
            if let Err(error) = service.retry_pending() {
                errors.push(format!("Host service '{id}': {error}"));
            }
        }
        if errors.is_empty() {
            Ok(())
        } else {
            Err(errors.join("; "))
        }
    }
    pub fn effect_result(&self, service: &str, session: u64, ticket: u64) -> Value {
        self.services.get(service).map_or_else(
            || serde_json::json!({"status":"unknown"}),
            |service| service.effect_result(session, ticket),
        )
    }
    pub fn acknowledge_effect(&mut self, service: &str, session: u64, ticket: u64) -> bool {
        self.services
            .get_mut(service)
            .is_some_and(|service| service.acknowledge_effect(session, ticket))
    }
    pub fn reset(&mut self) -> Result<(), String> {
        let mut errors = vec![];
        for (id, service) in &mut self.services {
            if let Err(error) = service.reset() {
                errors.push(format!("Host service '{id}' reset: {error}"));
            }
        }
        if errors.is_empty() {
            Ok(())
        } else {
            Err(errors.join("; "))
        }
    }
    pub fn stop(&mut self) {
        for service in self.services.values_mut() {
            service.stop();
        }
        self.enabled = false;
    }
    pub fn slot_diagnostics(&self, slot: &str) -> Option<Value> {
        let id = self.slots.get(slot)?;
        self.services.get(id).map(|service| service.diagnostics())
    }

    /// The worker publishes current fields continuously. Historical receipts
    /// can be materialized later, without sampling a newer service state.
    pub fn frame_diagnostics(&self) -> (Value, ServiceHistory) {
        let mut history = ServiceHistory::default();
        let fields = self
            .services
            .iter()
            .map(|(id, service)| (id.clone(), service.frame_diagnostics(id, &mut history)))
            .collect();
        (Value::Object(fields), history)
    }

    pub fn diagnostics(&self) -> Value {
        Value::Object(
            self.services
                .iter()
                .map(|(id, service)| (id.clone(), service.diagnostics()))
                .collect(),
        )
    }
}
impl Drop for HostServices {
    fn drop(&mut self) {
        self.stop();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::sync::atomic::{AtomicUsize, Ordering};

    pub(super) struct SeedService;
    #[test]
    fn failed_background_setup_stops_the_whole_candidate_before_play() {
        type Log = Arc<std::sync::Mutex<Vec<(&'static str, &'static str)>>>;
        struct Probe {
            id: &'static str,
            log: Log,
        }
        impl HostService for Probe {
            fn enable_background_writes(&mut self) -> Result<(), String> {
                self.log.lock().unwrap().push((self.id, "select"));
                if self.id == "second" {
                    return Err("refused".into());
                }
                Ok(())
            }
            fn consume(&mut self, _: &[GameEvent]) -> Result<(), String> {
                panic!("A rejected candidate cannot run")
            }
            fn reset(&mut self) -> Result<(), String> {
                Ok(())
            }
            fn set_enabled(&mut self, _: bool) {}
            fn stop(&mut self) {
                self.log.lock().unwrap().push((self.id, "stop"));
            }
            fn diagnostics(&self) -> Value {
                Value::Null
            }
        }
        let log = Arc::new(std::sync::Mutex::new(vec![]));
        let mut services = HostServices::default();
        for id in ["first", "second", "third"] {
            let probe = Probe {
                id,
                log: log.clone(),
            };
            services.services.insert(id.into(), Box::new(probe));
        }
        let result = services.with_background_writes();
        assert_eq!(result.err().unwrap(), "Host service 'second': refused");
        assert_eq!(
            *log.lock().unwrap(),
            [
                ("first", "select"),
                ("second", "select"),
                ("first", "stop"),
                ("second", "stop"),
                ("third", "stop"),
            ]
        );
    }

    struct EffectService {
        failing: bool,
        calls: Arc<AtomicUsize>,
        resets: Arc<AtomicUsize>,
        saved: Arc<std::sync::Mutex<Vec<GameEvent>>>,
    }
    impl HostService for EffectService {
        fn consume(&mut self, events: &[GameEvent]) -> Result<(), String> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            if self.failing {
                Err("fixture consume failure".into())
            } else {
                self.saved.lock().unwrap().extend_from_slice(events);
                Ok(())
            }
        }
        fn reset(&mut self) -> Result<(), String> {
            self.resets.fetch_add(1, Ordering::SeqCst);
            if self.failing {
                Err("fixture reset failure".into())
            } else {
                Ok(())
            }
        }
        fn set_enabled(&mut self, _: bool) {}
        fn stop(&mut self) {}
        fn diagnostics(&self) -> Value {
            Value::Null
        }
    }
    #[test]
    fn failed_audio_cannot_starve_committed_persistence_events_or_other_service_resets() {
        let mut registry = HostServiceRegistry::new();
        let calls = Arc::new(AtomicUsize::new(0));
        let resets = Arc::new(AtomicUsize::new(0));
        let saved = Arc::new(std::sync::Mutex::new(vec![]));
        let mut requests = vec![];
        for (id, failing) in [
            (WAV_SERVICE_ID, true),
            (PERSISTENCE_SERVICE_ID, false),
            ("z.failure", true),
        ] {
            let calls = calls.clone();
            let resets = resets.clone();
            let saved = saved.clone();
            registry
                .register(id, move |_, _| {
                    Ok(Box::new(EffectService {
                        failing,
                        calls: calls.clone(),
                        resets: resets.clone(),
                        saved: saved.clone(),
                    }))
                })
                .unwrap();
            requests.push(HostServiceRequest {
                id: id.into(),
                config: Value::Null,
                asset_references: Default::default(),
            });
        }
        let context = HostServiceContext {
            asset_root: Path::new("missing"),
            asset_paths: &BTreeMap::new(),
            resolve_relative: |_, _| unreachable!("No fixture asset lookup"),
            retired: Arc::new(AtomicBool::new(false)),
        };
        let mut services = registry.build(&requests, &context, true).unwrap();
        let error = services
            .consume(&[GameEvent::new("fixture.save", json!({"data":7}))])
            .unwrap_err();
        assert!(error.contains("audio.wav") && error.contains("z.failure"));
        assert_eq!(calls.load(Ordering::SeqCst), 3);
        assert_eq!(
            *saved.lock().unwrap(),
            vec![GameEvent::new("fixture.save", json!({"data":7}))]
        );
        let error = services.reset().unwrap_err();
        assert!(error.contains("audio.wav") && error.contains("z.failure"));
        assert_eq!(resets.load(Ordering::SeqCst), 3);
    }
    impl HostService for SeedService {
        fn initial_module_data(&self) -> BTreeMap<String, Value> {
            BTreeMap::from([("fixture.seed".into(), Value::Null)])
        }
        fn consume(&mut self, _: &[GameEvent]) -> Result<(), String> {
            Ok(())
        }
        fn reset(&mut self) -> Result<(), String> {
            Ok(())
        }
        fn set_enabled(&mut self, _: bool) {}
        fn stop(&mut self) {}
        fn diagnostics(&self) -> Value {
            Value::Null
        }
    }
    #[test]
    fn duplicate_bootstrap_namespaces_are_rejected_and_disabled_owner_has_no_seed() {
        let mut registry = HostServiceRegistry::new();
        registry
            .register("a", |_, _| Ok(Box::new(SeedService)))
            .unwrap();
        registry
            .register("b", |_, _| Ok(Box::new(SeedService)))
            .unwrap();
        let request = |id: &str| HostServiceRequest {
            id: id.into(),
            config: Value::Null,
            asset_references: Default::default(),
        };
        let context = HostServiceContext {
            asset_root: Path::new("missing"),
            asset_paths: &BTreeMap::new(),
            resolve_relative: |_, _| unreachable!("No fixture asset lookup"),
            retired: Arc::new(AtomicBool::new(false)),
        };
        assert_eq!(
            registry
                .build(&[request("a")], &context, true)
                .unwrap()
                .initial_module_data()
                .unwrap()["fixture.seed"],
            Value::Null
        );
        assert!(
            registry
                .build(&[request("a"), request("b")], &context, true)
                .unwrap()
                .initial_module_data()
                .unwrap_err()
                .contains("duplicate bootstrap key")
        );
        assert!(
            registry
                .build(&[request("a"), request("b")], &context, false)
                .unwrap()
                .initial_module_data()
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn disabled_or_omitted_requests_never_invoke_installed_factories() {
        let calls = Arc::new(AtomicUsize::new(0));
        let seen = calls.clone();
        let mut registry = HostServiceRegistry::new();
        registry
            .register("fixture.service", move |_, _| {
                seen.fetch_add(1, Ordering::SeqCst);
                Err("Factory must not run".into())
            })
            .unwrap();
        let context = HostServiceContext {
            asset_root: Path::new("missing-root"),
            asset_paths: &BTreeMap::new(),
            resolve_relative: |_, _| unreachable!("No fixture asset lookup"),
            retired: Arc::new(AtomicBool::new(false)),
        };
        let request = HostServiceRequest {
            id: "fixture.service".into(),
            config: Value::Null,
            asset_references: BTreeSet::new(),
        };
        assert!(registry.build(&[], &context, true).unwrap().is_empty());
        let mut disabled = registry
            .build(std::slice::from_ref(&request), &context, false)
            .unwrap();
        disabled.set_enabled(true);
        disabled
            .consume(&[GameEvent::new("fixture.event", Value::Null)])
            .unwrap();
        disabled.reset().unwrap();
        disabled.stop();
        assert_eq!(disabled.diagnostics(), json!({}));
        assert_eq!(calls.load(Ordering::SeqCst), 0);
        assert!(
            registry
                .build(&[request], &context, true)
                .err()
                .unwrap()
                .contains("Factory must not run")
        );
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        let unknown = HostServiceRequest {
            id: "optional.not-installed".into(),
            config: Value::Null,
            asset_references: BTreeSet::new(),
        };
        assert!(
            HostServiceRegistry::new()
                .build(std::slice::from_ref(&unknown), &context, false)
                .unwrap()
                .is_empty()
        );
        assert!(
            HostServiceRegistry::new()
                .build(&[unknown], &context, true)
                .is_err()
        );
    }

    #[test]
    fn duplicate_requests_are_rejected_before_any_factory_construction() {
        let calls = Arc::new(AtomicUsize::new(0));
        let seen = calls.clone();
        let mut registry = HostServiceRegistry::new();
        registry
            .register("fixture.service", move |_, _| {
                seen.fetch_add(1, Ordering::SeqCst);
                Err("not reached".into())
            })
            .unwrap();
        let request = HostServiceRequest {
            id: "fixture.service".into(),
            config: Value::Null,
            asset_references: BTreeSet::new(),
        };
        let context = HostServiceContext {
            asset_root: Path::new("missing-root"),
            asset_paths: &BTreeMap::new(),
            resolve_relative: |_, _| unreachable!("No fixture asset lookup"),
            retired: Arc::new(AtomicBool::new(false)),
        };
        assert!(
            registry
                .build(&[request.clone(), request], &context, true)
                .err()
                .unwrap()
                .contains("unique")
        );
        assert_eq!(calls.load(Ordering::SeqCst), 0);
    }
}
