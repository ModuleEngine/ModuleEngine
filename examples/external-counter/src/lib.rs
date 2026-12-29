//! Game-owned code shared by two independent binaries.
pub mod counter;
use module_engine_core::CompositionContext;
use std::path::Path;

// The bootstrap writes this file before Cargo is invoked. Each project owns its
// pin independently; neither runtime launch nor Cargo searches for the engine.
pub const SDK_PIN: &str = include_str!("../sdk.lock.json");

pub fn composition(root: &Path) -> Result<CompositionContext, String> {
    module_engine_player::composition_with(root, |_, systems| {
        systems.enable_system_access_checks();
        counter::install(systems)
    })
}
