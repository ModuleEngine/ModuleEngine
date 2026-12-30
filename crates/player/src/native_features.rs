//! Composition-root metadata for native package selection. No game rules live here.
use module_engine_core::{CompositionContext, GraphDocument, ModuleRegistry, SystemRegistry};
#[cfg(any(feature = "audio", feature = "persistence"))]
use module_engine_host_services::HostServiceManifest;
use module_engine_host_services::PREFERENCES_STORAGE_SLOT;
use std::collections::{BTreeMap, BTreeSet};

pub use crate::install::KNOWN_NATIVE_FEATURES;

/// A source installer declares which native feature owns its contracts. A base
/// contract is always compiled; a missing mapping is an error, never a default.
#[derive(Clone, Default)]
pub struct NativeFeatureCatalog {
    modules: BTreeMap<String, Option<String>>,
    presentations: BTreeMap<String, String>,
    services: BTreeMap<String, String>,
    service_slots: BTreeMap<&'static str, &'static str>,
}
impl NativeFeatureCatalog {
    /// Filter a composition's already-installed contracts by known source-game
    /// ownership. The composition proves availability; this catalog supplies
    /// native-package ownership, which need not cover separately installed
    /// source extensions. Export still rejects any unmapped native owner.
    pub fn module_available_in_profile(&self, id: &str, selected: Option<&str>) -> bool {
        match self.modules.get(id) {
            Some(Some(feature)) if self.presentations.values().any(|owner| owner == feature) => {
                selected == Some(feature.as_str())
            }
            _ => true,
        }
    }
    pub fn register_base(
        &mut self,
        modules: impl IntoIterator<Item = String>,
    ) -> Result<(), String> {
        let mut candidate = self.clone();
        for id in modules {
            if id.trim().is_empty() || candidate.modules.get(&id).is_some_and(Option::is_some) {
                return Err(format!(
                    "Native base contract has invalid or conflicting owner: {id}"
                ));
            }
            candidate.modules.insert(id, None);
        }
        *self = candidate;
        Ok(())
    }
    pub fn register(
        &mut self,
        feature: &str,
        modules: impl IntoIterator<Item = String>,
        presentations: impl IntoIterator<Item = String>,
        services: impl IntoIterator<Item = String>,
    ) -> Result<(), String> {
        if feature.is_empty()
            || !feature
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        {
            return Err("Native feature needs a portable lowercase identifier".into());
        }
        let mut candidate = self.clone();
        for (kind, ids) in [
            ("module", modules.into_iter().collect::<Vec<_>>()),
            ("presentation", presentations.into_iter().collect()),
            ("service", services.into_iter().collect()),
        ] {
            for id in ids {
                if id.trim().is_empty() {
                    return Err(format!("Native {kind} needs a nonempty contract ID"));
                }
                let conflict = match kind {
                    "module" => candidate
                        .modules
                        .insert(id.clone(), Some(feature.into()))
                        .is_some(),
                    "presentation" => candidate
                        .presentations
                        .insert(id.clone(), feature.into())
                        .is_some(),
                    _ => candidate
                        .services
                        .insert(id.clone(), feature.into())
                        .is_some(),
                };
                if conflict {
                    return Err(format!("Native {kind} has multiple owners: {id}"));
                }
            }
        }
        *self = candidate;
        Ok(())
    }
    #[cfg(any(feature = "audio", feature = "persistence"))]
    pub(crate) fn register_service(
        &mut self,
        feature: &str,
        manifest: HostServiceManifest,
    ) -> Result<(), String> {
        if let Some(slot) = manifest.slot
            && self.service_slots.contains_key(slot)
        {
            return Err(format!(
                "Native service slot has multiple providers: {slot}"
            ));
        }
        self.register(feature, [], [], manifest.ids().map(str::to_owned))?;
        if let Some(slot) = manifest.slot {
            self.service_slots.insert(slot, manifest.id);
        }
        Ok(())
    }

    pub fn select(
        &self,
        modules: impl IntoIterator<Item = String>,
        presentations: impl IntoIterator<Item = String>,
        services: impl IntoIterator<Item = String>,
    ) -> Result<BTreeSet<String>, String> {
        let mut result = BTreeSet::from(["ui".into()]);
        for id in modules {
            match self.modules.get(&id) {
                Some(Some(feature)) => {
                    result.insert(feature.clone());
                }
                Some(None) => {}
                None => {
                    return Err(format!(
                        "Player has no compiled feature mapping for module '{id}'"
                    ));
                }
            }
        }
        for (kind, ids, mapping) in [
            (
                "presentation",
                presentations.into_iter().collect::<Vec<_>>(),
                &self.presentations,
            ),
            ("service", services.into_iter().collect(), &self.services),
        ] {
            for id in ids {
                result.insert(
                    mapping
                        .get(&id)
                        .ok_or_else(|| {
                            format!("Player has no compiled feature mapping for {kind} '{id}'")
                        })?
                        .clone(),
                );
            }
        }
        Ok(result)
    }
    pub fn select_document(
        &self,
        document: &GraphDocument,
        composition: &CompositionContext,
    ) -> Result<BTreeSet<String>, String> {
        let required = composition.required_contracts(document)?;
        let mut presentations = Vec::new();
        let mut services = Vec::new();
        if let Some(game) = &document.game {
            if let Some(preferences) = &game.player_preferences {
                preferences.validate()?;
                let id = self
                    .service_slots
                    .get(PREFERENCES_STORAGE_SLOT)
                    .ok_or("Player preferences storage service is not installed")?;
                services.push((*id).into());
            }
            for contribution in composition
                .systems
                .active_game_contributions(&game.execution)
            {
                presentations.push(contribution.id.clone());
                services.extend(
                    (contribution.service_requests)(game)?
                        .into_iter()
                        .map(|request| request.id),
                );
            }
        }
        self.select(
            required
                .module_versions
                .into_keys()
                .chain(composition.animation_requirements(document)?),
            presentations,
            services,
        )
    }
}

/// Specific source packages are installed here, rather than in generic exporters.
pub fn installed_native_features() -> Result<NativeFeatureCatalog, String> {
    let mut catalog = NativeFeatureCatalog::default();
    let mut base = SystemRegistry::builtin();
    crate::source_modules::install(&mut base)?;
    catalog.register_base(base.module_versions().keys().cloned())?;
    catalog.register_base(
        ModuleRegistry::builtin()
            .descriptors()
            .iter()
            .map(|m| m.id.clone()),
    )?;
    let features = crate::compiled_features();
    let animation = module_engine_animation_composition::catalog(
        features.contains("animation-gltf"),
        features.contains("animation-solvers"),
    )?;
    let default = animation.default_solver().map(|solver| solver.id);
    catalog.register(
        "animation-gltf",
        default.into_iter().map(str::to_owned),
        [],
        [],
    )?;
    catalog.register(
        "animation-solvers",
        animation
            .solvers()
            .filter(|solver| Some(solver.id) != default)
            .map(|solver| solver.id.into()),
        [],
        [],
    )?;
    crate::InstallContext::NativeFeatures(&mut catalog).install_selected(&features)?;
    Ok(catalog)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    #[test]
    fn selected_native_packages_install_only_their_own_graph_contracts() {
        let root = Path::new(".");
        let compiled = crate::compiled_features();
        let installed = crate::composition_at(root).unwrap();
        let catalog = installed_native_features().unwrap();
        for id in ["custom.rust", "custom.rust.update"] {
            assert!(catalog.select([id.into()], [], []).is_err(), "{id}");
        }
        let contracts = [
            (
                "arpg",
                "game.interaction-feedback",
                Some("arpg.presentation"),
            ),
            ("arpg", "game.movement", Some("arpg.presentation")),
            ("puzzle", "puzzle.turn", Some("puzzle.presentation")),
            ("g1", "g1.rules", Some("g1.presentation")),
            ("rapier-physics", "physics.rapier", None),
            ("aabb-physics", "physics.aabb", None),
            ("vulkan", "render.vulkan", None),
            ("vulkan", "gpu.color_encode", None),
        ];
        let neutral = crate::composition_for_features(root, &BTreeSet::new()).unwrap();
        for (feature, id, presentation) in contracts {
            let version = compiled
                .contains(feature)
                .then_some(env!("CARGO_PKG_VERSION"));
            assert_eq!(installed.module_version(id), version, "{id}");
            assert_eq!(neutral.module_version(id), None, "{id}");
            let selected = catalog.select([id.into()], presentation.map(str::to_owned), []);
            if version.is_none() {
                assert!(selected.is_err(), "{id}");
                continue;
            }
            assert_eq!(
                selected.unwrap(),
                BTreeSet::from(["ui".into(), feature.into()])
            );
            let subset =
                crate::composition_for_features(root, &BTreeSet::from([feature.into()])).unwrap();
            for (owner, id, _) in contracts {
                assert_eq!(
                    subset.module_version(id),
                    if owner == feature { version } else { None },
                    "{feature}: {id}"
                );
            }
            let contributions = subset
                .systems
                .game_contributions()
                .map(|entry| entry.id.as_str())
                .collect::<Vec<_>>();
            assert_eq!(
                contributions,
                presentation.into_iter().collect::<Vec<_>>(),
                "{feature}"
            );
        }
    }

    #[test]
    fn native_service_mapping_agrees_with_the_application_registry() {
        let compiled = crate::compiled_features();
        let catalog = installed_native_features().unwrap();
        // Installation has no filesystem side effects, even with a non-directory state root.
        let state_root = Path::new(env!("CARGO_MANIFEST_DIR")).join("Cargo.toml");
        let services = crate::service_registry_at(state_root).unwrap();
        assert_eq!(
            catalog.select([], [], []).unwrap(),
            BTreeSet::from(["ui".into()])
        );
        for (feature, id) in [
            ("audio", module_engine_host_services::AUDIO_SERVICE_ID),
            ("audio", module_engine_host_services::WAV_SERVICE_ID),
            (
                "persistence",
                module_engine_host_services::PERSISTENCE_SERVICE_ID,
            ),
        ] {
            assert_eq!(services.contains(id), compiled.contains(feature), "{id}");
            let selected = catalog.select([], [], [id.into()]);
            if compiled.contains(feature) {
                assert_eq!(
                    selected.unwrap(),
                    BTreeSet::from(["ui".into(), feature.into()])
                );
            } else {
                assert!(selected.is_err(), "{id}");
            }
        }
    }

    #[test]
    fn source_profile_filters_by_registered_ownership_instead_of_game_names() {
        let mut catalog = NativeFeatureCatalog::default();
        catalog.register_base(["world.ecs".into()]).unwrap();
        catalog
            .register(
                "strategy",
                ["tactics.orders".into()],
                ["tactics.hud".into()],
                [],
            )
            .unwrap();
        catalog
            .register("renderer", ["renderer.forward".into()], [], [])
            .unwrap();
        assert!(catalog.module_available_in_profile("world.ecs", None));
        assert!(catalog.module_available_in_profile("renderer.forward", Some("strategy")));
        assert!(catalog.module_available_in_profile("tactics.orders", Some("strategy")));
        assert!(!catalog.module_available_in_profile("tactics.orders", None));
        assert!(!catalog.module_available_in_profile("tactics.orders", Some("other")));
        assert!(catalog.module_available_in_profile("additional.installed.source", None));
        assert!(
            catalog
                .select(["additional.installed.source".into()], [], [])
                .is_err()
        );
    }
    #[cfg(feature = "g1")]
    #[test]
    fn g1_selects_only_its_explicit_source_and_requested_services() {
        let catalog = installed_native_features().unwrap();
        assert_eq!(
            catalog
                .select(["g1.rules".into()], ["g1.presentation".into()], [])
                .unwrap(),
            BTreeSet::from(["ui".into(), "g1".into()])
        );
    }
    #[cfg(not(feature = "g1"))]
    #[test]
    fn omitted_g1_cannot_activate_by_contract_id() {
        assert!(
            installed_native_features()
                .unwrap()
                .select(["g1.rules".into()], [], [])
                .is_err()
        );
    }
    #[cfg(feature = "vulkan")]
    #[test]
    fn nested_gpu_pass_contracts_select_their_registered_renderer_package() {
        let catalog = installed_native_features().unwrap();
        let expected: BTreeSet<_> = std::iter::once("render.vulkan".into())
            .chain(
                module_engine_vulkan::module_descriptors()
                    .into_iter()
                    .map(|pass| pass.id),
            )
            .collect();
        let mapped: BTreeSet<_> = catalog
            .modules
            .iter()
            .filter(|(_, feature)| feature.as_deref() == Some("vulkan"))
            .map(|(id, _)| id.clone())
            .collect();
        assert_eq!(mapped, expected);
        assert_eq!(
            catalog.select(["gpu.color_encode".into()], [], []).unwrap(),
            BTreeSet::from(["ui".into(), "vulkan".into()])
        );
    }
    #[cfg(not(feature = "vulkan"))]
    #[test]
    fn absent_renderer_package_cannot_activate_nested_passes_implicitly() {
        assert!(
            installed_native_features()
                .unwrap()
                .select(["gpu.color_encode".into()], [], [])
                .is_err()
        );
    }
    #[test]
    fn independent_racing_package_and_services_select_only_their_owners() {
        let mut catalog = NativeFeatureCatalog::default();
        catalog.register_base(["world".into()]).unwrap();
        catalog
            .register("racing", ["race.laps".into()], ["race.hud".into()], [])
            .unwrap();
        catalog
            .register("storage", [], [], ["profile.store".into()])
            .unwrap();
        assert_eq!(
            catalog.select(["world".into()], [], []).unwrap(),
            BTreeSet::from(["ui".into()])
        );
        assert_eq!(
            catalog
                .select(
                    ["race.laps".into()],
                    ["race.hud".into()],
                    ["profile.store".into()]
                )
                .unwrap(),
            BTreeSet::from(["ui".into(), "racing".into(), "storage".into()])
        );
        assert!(catalog.select([], [], ["missing".into()]).is_err());
        assert!(catalog.select(["unmapped".into()], [], []).is_err());
    }
    #[test]
    fn conflicting_registration_is_atomic_and_cannot_steal_contracts() {
        let mut catalog = NativeFeatureCatalog::default();
        catalog.register("one", ["owned".into()], [], []).unwrap();
        assert!(
            catalog
                .register("two", ["new".into(), "owned".into()], [], [])
                .is_err()
        );
        assert!(catalog.select(["new".into()], [], []).is_err());
        assert_eq!(
            catalog.select(["owned".into()], [], []).unwrap(),
            BTreeSet::from(["ui".into(), "one".into()])
        );
    }
}
