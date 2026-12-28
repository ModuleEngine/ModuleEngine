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

// BEGIN native packages: player table
pub const KNOWN_NATIVE_FEATURES: &[&str] = &[
    "ui",
    "arpg",
    "puzzle",
    "g1",
    "vulkan",
    "audio",
    "persistence",
    "rapier-physics",
    "aabb-physics",
    "animation-gltf",
    "animation-solvers",
];

pub(crate) const COMPILED_NATIVE_FEATURES: &[&str] = &[
    #[cfg(feature = "ui")]
    "ui",
    #[cfg(feature = "arpg")]
    "arpg",
    #[cfg(feature = "puzzle")]
    "puzzle",
    #[cfg(feature = "g1")]
    "g1",
    #[cfg(feature = "vulkan")]
    "vulkan",
    #[cfg(feature = "audio")]
    "audio",
    #[cfg(feature = "persistence")]
    "persistence",
    #[cfg(feature = "rapier-physics")]
    "rapier-physics",
    #[cfg(feature = "aabb-physics")]
    "aabb-physics",
    #[cfg(feature = "animation-gltf")]
    "animation-gltf",
    #[cfg(feature = "animation-solvers")]
    "animation-solvers",
];

type NativeInstaller = fn(&mut InstallContext<'_>, &str) -> Result<(), String>;
#[rustfmt::skip]
const NATIVE_INSTALLERS: &[(&str, NativeInstaller)] = &[
    #[cfg(feature = "arpg")]
    ("arpg", |context, feature| {
        context.install_gameplay(
            feature,
            module_engine_arpg::manifest::MANIFEST,
            module_engine_arpg::install,
        )?;
        #[cfg(feature = "ui")]
        context.install_presentation(module_engine_arpg::ui::install)?;
        Ok(())
    }),
    #[cfg(feature = "puzzle")]
    ("puzzle", |context, feature| {
        context.install_gameplay(
            feature,
            module_engine_project_puzzle::MANIFEST,
            module_engine_project_puzzle::install,
        )?;
        #[cfg(feature = "ui")]
        context.install_presentation(module_engine_project_puzzle::ui::install)?;
        Ok(())
    }),
    #[cfg(feature = "g1")]
    ("g1", |context, feature| {
        context.install_gameplay(
            feature,
            module_engine_g1::MANIFEST,
            module_engine_g1::install,
        )?;
        #[cfg(feature = "ui")]
        context.install_presentation(module_engine_g1::ui::install)?;
        Ok(())
    }),
    #[cfg(feature = "rapier-physics")]
    ("rapier-physics", |context, feature| context.install_rapier(feature)),
    #[cfg(feature = "aabb-physics")]
    ("aabb-physics", |context, feature| context.install_aabb(feature)),
    #[cfg(feature = "vulkan")]
    ("vulkan", |context, feature| context.install_vulkan(feature)),
    #[cfg(feature = "audio")]
    ("audio", |context, feature| context.install_audio(feature)),
    #[cfg(feature = "persistence")]
    ("persistence", |context, feature| context.install_storage(feature)),
];

pub(crate) fn linked_libraries() -> impl Iterator<Item = crate::capabilities::LinkedLibrary> {
    type Provider = fn() -> Vec<crate::capabilities::LinkedLibrary>;
    const PROVIDERS: &[Provider] = &[
        #[cfg(feature = "g1")]
        || {
            module_engine_g1::library_capabilities()
                .into_iter()
                .map(|library| crate::capabilities::LinkedLibrary {
                    id: library.id,
                    label: library.label,
                    purpose: library.purpose,
                    gameplay: library.gameplay,
                    package: "module-engine-game-kit",
                    version: module_engine_g1::library_package_version(),
                })
                .collect()
        },
    ];
    PROVIDERS.iter().flat_map(|provider| provider())
}
// END native packages: player table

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
            Self::ScriptRuntimes(registry) => {
                module_engine_script::install_packaged_rust_runtime(registry)
            }
            _ => Err("A Rust Custom installer needs the system or script runtime registry".into()),
        }
    }

    pub(crate) fn install_selected(&mut self, features: &BTreeSet<String>) -> Result<(), String> {
        for &(feature, install) in NATIVE_INSTALLERS {
            if features.contains(feature) {
                install(self, feature)?;
            }
        }
        Ok(())
    }

    #[cfg(feature = "rapier-physics")]
    fn install_rapier(&mut self, feature: &str) -> Result<(), String> {
        self.install_systems(feature, module_engine_physics_rapier::install)
    }

    #[cfg(feature = "aabb-physics")]
    fn install_aabb(&mut self, feature: &str) -> Result<(), String> {
        self.install_systems(feature, module_engine_physics_aabb::install)
    }

    #[cfg(feature = "vulkan")]
    fn install_vulkan(&mut self, feature: &str) -> Result<(), String> {
        self.install_modules(feature, |registry, root| {
            module_engine_vulkan::install(registry, root).map_err(|error| error.to_string())
        })
    }

    #[cfg(feature = "audio")]
    fn install_audio(&mut self, feature: &str) -> Result<(), String> {
        self.install_service(
            feature,
            module_engine_host_services::AUDIO_SERVICE_MANIFEST,
            |registry, _| module_engine_host_services::install_audio(registry),
        )
    }

    #[cfg(feature = "persistence")]
    fn install_storage(&mut self, feature: &str) -> Result<(), String> {
        self.install_service(
            feature,
            module_engine_host_services::PERSISTENCE_SERVICE_MANIFEST,
            install_persistence,
        )
    }

    #[cfg(any(feature = "rapier-physics", feature = "aabb-physics"))]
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
}

// BEGIN native packages: game adapter gate
#[cfg(any(feature = "arpg", feature = "puzzle", feature = "g1"))]
// END native packages: game adapter gate
impl InstallContext<'_> {
    fn install_gameplay(
        &mut self,
        feature: &str,
        manifest: module_engine_core::GameplayManifest,
        install: fn(&mut SystemRegistry) -> Result<(), String>,
    ) -> Result<(), String> {
        if feature != manifest.native_feature {
            return Err(format!(
                "Gameplay manifest declares native feature {:?}, expected {feature:?}",
                manifest.native_feature
            ));
        }
        let module = manifest.module_manifest();
        module.validate()?;
        match self {
            Self::Systems(registry) => install(registry),
            Self::NativeFeatures(catalog) => catalog.register(
                feature,
                manifest.systems.iter().map(|role| role.module.into()),
                [module.id],
                [],
            ),
            _ => Ok(()),
        }
    }

    #[cfg(feature = "ui")]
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
