//! Native animation composition for Editor and feature-selected Player builds.
use module_engine_core::PoseRegistry;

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

fn install_extensions(_registry: &mut PoseRegistry, _extensions: bool) -> Result<(), String> {
    Ok(())
}
