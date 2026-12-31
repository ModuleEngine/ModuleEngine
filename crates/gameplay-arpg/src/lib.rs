//! Optional ARPG rules and presentation installed through the common contracts.
use module_engine_core::*;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

mod components;
mod events;
mod feedback;
pub mod manifest;
mod presentation;
mod project;
mod queries;
mod state;
mod systems;
mod verification;

pub use components::*;
pub use events::*;
pub use presentation::*;
pub use project::*;
pub use queries::*;
pub use state::*;
pub use verification::*;

#[cfg(feature = "ui")]
pub mod ui;

#[cfg(test)]
mod test_fixtures;
#[cfg(test)]
pub(crate) use test_fixtures::demo_project;

#[cfg(test)]
pub(crate) trait ProjectExt {
    fn demo() -> Self;
}
#[cfg(test)]
impl ProjectExt for GameProject {
    fn demo() -> Self {
        demo_project()
    }
}

/// One native installation; UI hosts select the package's optional callbacks.
pub fn install(registry: &mut SystemRegistry) -> Result<(), String> {
    register_arpg_component_schemas(registry.components_mut())?;
    systems::register_arpg_systems(registry);
    feedback::install(registry)?;
    install_project_contracts(registry)?;
    registry.register_game_contribution(host_contribution())?;
    registry.register_tick_data_with_validation(
        manifest::MANIFEST.contribution,
        state::prepare_frame,
        state::publish_frame,
        state::validate_frame,
    )?;
    registry.register_presentation_scope(
        manifest::MANIFEST.contribution,
        module_engine_core::GamePresentationScope {
            supports_deferred_skinning: true,
            appearance_objects: presentation::hit_flash_objects,
            ..Default::default()
        },
    )?;
    for (id, label, purpose) in [
        (
            manifest::INPUT.module,
            "ARPG player intentions",
            "Translate player movement and aim into the ARPG's actor intentions.",
        ),
        (
            manifest::AI.module,
            "ARPG enemy behavior",
            "Choose pursuit and attack intentions using the ARPG enemy rules.",
        ),
        (
            manifest::MOVEMENT.module,
            "ARPG actor movement",
            "Move ARPG actors and publish previous positions for the collision step.",
        ),
        (
            manifest::COLLISION.module,
            "ARPG obstacle collision",
            "Resolve the ARPG actors against its authored obstacles; not a general rigid-body physics service.",
        ),
        (
            manifest::COMBAT.module,
            "ARPG melee combat",
            "Apply the game's attack areas, hit timing and damage rules.",
        ),
        (
            manifest::HEALTH.module,
            "ARPG health and outcome",
            "Apply ARPG health, death and configured victory/defeat rules.",
        ),
        (
            manifest::PORTALS.module,
            "ARPG scene transitions",
            "Apply the game's portal conditions and carry selected actors into another scene.",
        ),
        (
            manifest::FEEDBACK.module,
            "ARPG interaction feedback",
            "Count hits and give the configured object a color and sound event on interaction.",
        ),
        (
            manifest::AUDIO.module,
            "ARPG sound events",
            "Translate ARPG gameplay events into game-selected sound cue requests; native playback is a separate service.",
        ),
    ] {
        registry.describe_module(
            id,
            CapabilityMetadata::new(
                label,
                purpose,
                CapabilityOwner::Gameplay,
                CapabilityKind::ExecutableSystem,
                env!("CARGO_PKG_NAME"),
            )
            .configured_by([
                CapabilityConfiguration::ExecutionGraph,
                CapabilityConfiguration::ComponentFields,
                CapabilityConfiguration::NativeSource,
            ]),
        )?;
    }
    registry.describe_contribution(manifest::MANIFEST.contribution, CapabilityMetadata::new(
        "ARPG host integration", "Adapt the ARPG camera, scene, input, events and optional service requests to a host; UI callbacks are separately compiled.",
        CapabilityOwner::Gameplay, CapabilityKind::HostContribution, env!("CARGO_PKG_NAME"),
    ).configured_by([CapabilityConfiguration::NativeSource]))?;
    Ok(())
}

/// Compare every portable session field, ignoring only process-local ARPG
/// incarnation tokens through the typed frame equality contract.
pub fn states_equivalent(left: &GameState, right: &GameState) -> bool {
    let (Ok(left_frame), Ok(right_frame)) = (state::read_frame(left), state::read_frame(right))
    else {
        return false;
    };
    let mut left_data = left.module_data.clone();
    let mut right_data = right.module_data.clone();
    left_data.remove(FRAME_KEY);
    right_data.remove(FRAME_KEY);
    left.scene == right.scene
        && left.time == right.time
        && left.tick == right.tick
        && left.world == right.world
        && left.control == right.control
        && left_data == right_data
        && left_frame == right_frame
}

pub fn registry() -> SystemRegistry {
    let mut registry = SystemRegistry::builtin();
    install(&mut registry).expect("Valid source ARPG contracts");
    registry
}

pub fn session(project: GameProject, kind: WorldKind) -> Result<GameSession, String> {
    GameSession::new_with_registry(project, kind, registry())
}

#[cfg(test)]
mod health_preservation_tests;
