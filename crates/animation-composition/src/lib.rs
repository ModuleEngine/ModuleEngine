//! Native animation composition for Editor and feature-selected Player builds.
use module_engine_core::PoseRegistry;

#[cfg(feature = "extensions")]
pub const EXTENSION_SOURCE_FILES: &[&str] = &[
    "crates/animation-bone-sway/Cargo.toml",
    "crates/animation-bone-sway/src/lib.rs",
];
#[cfg(not(feature = "extensions"))]
pub const EXTENSION_SOURCE_FILES: &[&str] = &[];

pub fn catalog(legacy: bool, extensions: bool) -> Result<PoseRegistry, String> {
    let mut registry = PoseRegistry::default();
    #[cfg(feature = "gltf")]
    if legacy {
        registry.register(&module_engine_animation_gltf::SOLVER, true)?;
    }
    #[cfg(not(feature = "gltf"))]
    let _ = legacy;
    install_extensions(&mut registry, extensions)?;
    Ok(registry)
}

fn install_extensions(registry: &mut PoseRegistry, extensions: bool) -> Result<(), String> {
    #[cfg(feature = "extensions")]
    if extensions {
        registry.register(&module_engine_animation_bone_sway::SOLVER, false)?;
    }
    #[cfg(not(feature = "extensions"))]
    let _ = (registry, extensions);
    Ok(())
}
