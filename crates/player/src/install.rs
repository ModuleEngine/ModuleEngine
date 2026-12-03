//! Application assembly through the registries owned by Core, Host and UI.
use crate::native_features::NativeFeatureCatalog;
use module_engine_core::{ModuleRegistry, SystemRegistry};
#[cfg(feature = "ui")]
use module_engine_game_ui::{UiRegistry, authoring::AuthoringRegistry};
use module_engine_host_services::HostServiceRegistry;
use module_engine_script::ScriptRuntimeRegistry;
use std::{collections::BTreeSet, path::Path};

/// The registration destination for a step of application assembly. The
/// application supplies resource and state roots; module adapters keep their
/// existing registry interfaces.
pub enum InstallContext<'a> {
    Systems(&'a mut SystemRegistry),
    ScriptRuntimes(&'a mut ScriptRuntimeRegistry),
    Modules {
        registry: &'a mut ModuleRegistry,
        resource_root: &'a Path,
    },
    Services {
        registry: &'a mut HostServiceRegistry,
        state_root: Option<&'a Path>,
    },
    #[cfg(feature = "ui")]
    Presentations(&'a mut UiRegistry),
    #[cfg(feature = "ui")]
    Authoring(&'a mut AuthoringRegistry),
    NativeFeatures(&'a mut NativeFeatureCatalog),
}

impl InstallContext<'_> {
    /// Editor composition chooses its own authoring adapters. The standalone
    /// Player supplies runtime and presentation adapters only.
    #[cfg(feature = "ui")]
    pub fn install_authoring(
        &mut self,
        install: fn(&mut AuthoringRegistry) -> Result<(), String>,
    ) -> Result<(), String> {
        let Self::Authoring(registry) = self else {
            return Err("An authoring installer needs the authoring registry".into());
        };
        install(registry)
    }

    pub(crate) fn install_rust_custom(&mut self) -> Result<(), String> {
        match self {
            Self::Systems(registry) => module_engine_script::install_rust_system(registry),
            Self::ScriptRuntimes(registry) => module_engine_script::install_rust_runtime(registry),
            _ => Err("A Rust Custom installer needs the system or script runtime registry".into()),
        }
    }

    pub(crate) fn install_selected(&mut self, features: &BTreeSet<String>) -> Result<(), String> {
        #[cfg(not(any(
            feature = "arpg",
            feature = "puzzle",
            feature = "g1",
            feature = "rapier-physics",
            feature = "vulkan",
            feature = "audio",
            feature = "persistence",
        )))]
        let _ = features;
        #[cfg(feature = "arpg")]
        if features.contains(module_engine_arpg::manifest::MANIFEST.native_feature) {
            self.install_gameplay(
                module_engine_arpg::manifest::MANIFEST,
                module_engine_arpg::install,
            )?;
            #[cfg(feature = "ui")]
            self.install_presentation(module_engine_arpg::ui::install)?;
        }
        #[cfg(feature = "puzzle")]
        if features.contains(module_engine_project_puzzle::MANIFEST.native_feature) {
            self.install_gameplay(
                module_engine_project_puzzle::MANIFEST,
                module_engine_project_puzzle::install,
            )?;
            #[cfg(feature = "ui")]
            self.install_presentation(module_engine_project_puzzle::ui::install)?;
        }
        #[cfg(feature = "g1")]
        if features.contains(module_engine_g1::MANIFEST.native_feature) {
            self.install_gameplay(module_engine_g1::MANIFEST, module_engine_g1::install)?;
            #[cfg(feature = "ui")]
            self.install_presentation(module_engine_g1::ui::install)?;
        }
        #[cfg(feature = "rapier-physics")]
        if features.contains("rapier-physics") {
            self.install_systems("rapier-physics", module_engine_physics_rapier::install)?;
        }
        #[cfg(feature = "vulkan")]
        if features.contains("vulkan") {
            self.install_modules("vulkan", |registry, root| {
                module_engine_vulkan::install(registry, root).map_err(|error| error.to_string())
            })?;
        }
        #[cfg(feature = "audio")]
        if features.contains("audio") {
            self.install_service(
                "audio",
                module_engine_host_services::AUDIO_SERVICE_MANIFEST,
                |registry, _| module_engine_host_services::install_audio(registry),
            )?;
        }
        #[cfg(feature = "persistence")]
        if features.contains("persistence") {
            self.install_service(
                "persistence",
                module_engine_host_services::PERSISTENCE_SERVICE_MANIFEST,
                install_persistence,
            )?;
        }
        Ok(())
    }

    #[cfg(any(feature = "arpg", feature = "puzzle", feature = "g1"))]
    fn install_gameplay(
        &mut self,
        manifest: module_engine_core::GameplayManifest,
        install: fn(&mut SystemRegistry) -> Result<(), String>,
    ) -> Result<(), String> {
        let module = manifest.module_manifest();
        module.validate()?;
        match self {
            Self::Systems(registry) => install(registry),
            Self::NativeFeatures(catalog) => catalog.register(
                manifest.native_feature,
                manifest.systems.iter().map(|role| role.module.into()),
                [module.id],
                [],
            ),
            _ => Ok(()),
        }
    }

    #[cfg(feature = "rapier-physics")]
    fn install_systems(
        &mut self,
        feature: &str,
        install: fn(&mut SystemRegistry) -> Result<(), String>,
    ) -> Result<(), String> {
        match self {
            Self::Systems(registry) => install(registry),
            Self::NativeFeatures(catalog) => {
                let mut registry = SystemRegistry::builtin();
                let base = registry.installed_modules();
                install(&mut registry)?;
                catalog.register(
                    feature,
                    registry
                        .module_versions()
                        .keys()
                        .filter(|id| !base.contains(*id))
                        .cloned(),
                    registry
                        .game_contributions()
                        .map(|contribution| contribution.id.clone()),
                    [],
                )
            }
            _ => Ok(()),
        }
    }

    #[cfg(feature = "vulkan")]
    fn install_modules(
        &mut self,
        feature: &str,
        install: fn(&mut ModuleRegistry, &Path) -> Result<(), String>,
    ) -> Result<(), String> {
        match self {
            Self::Modules {
                registry,
                resource_root,
            } => install(registry, resource_root),
            Self::NativeFeatures(catalog) => {
                let mut registry = ModuleRegistry::builtin();
                let base_count = registry.descriptors().len();
                // Discover IDs from the adapter. This scratch registry never instantiates a renderer.
                install(&mut registry, Path::new("."))?;
                catalog.register(
                    feature,
                    registry.descriptors()[base_count..]
                        .iter()
                        .map(|module| module.id.clone()),
                    [],
                    [],
                )
            }
            _ => Ok(()),
        }
    }

    #[cfg(any(feature = "audio", feature = "persistence"))]
    fn install_service(
        &mut self,
        feature: &str,
        manifest: module_engine_host_services::HostServiceManifest,
        install: fn(&mut HostServiceRegistry, Option<&Path>) -> Result<(), String>,
    ) -> Result<(), String> {
        match self {
            Self::Services {
                registry,
                state_root,
            } => install(registry, *state_root),
            Self::NativeFeatures(catalog) => catalog.register_service(feature, manifest),
            _ => Ok(()),
        }
    }

    #[cfg(all(
        feature = "ui",
        any(feature = "arpg", feature = "puzzle", feature = "g1")
    ))]
    fn install_presentation(
        &mut self,
        install: fn(&mut UiRegistry) -> Result<(), String>,
    ) -> Result<(), String> {
        if let Self::Presentations(registry) = self {
            install(registry)?;
        }
        Ok(())
    }
}

#[cfg(feature = "persistence")]
fn install_persistence(
    registry: &mut HostServiceRegistry,
    state_root: Option<&Path>,
) -> Result<(), String> {
    use module_engine_host_services::{
        PERSISTENCE_SERVICE_MANIFEST, install_persistence_at, persistence_capability_metadata,
    };

    match state_root.map_or_else(crate::composition::default_state_root, |root| {
        Ok(root.into())
    }) {
        Ok(root) => install_persistence_at(registry, root),
        Err(error) => {
            let unavailable = module_engine_core::CapabilityFact::known(false, error.clone());
            registry.register_manifest(
                PERSISTENCE_SERVICE_MANIFEST,
                persistence_capability_metadata(),
                unavailable,
                move |_, _| Err(error.clone()),
            )
        }
    }
}
