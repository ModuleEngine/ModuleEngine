//! Stable source contracts and semantic roles of the reusable ARPG systems.
use module_engine_core::{GameplayManifest, GameplaySystemRole};

pub const INPUT: GameplaySystemRole = GameplaySystemRole::new("player-input", "game.input");
pub const AI: GameplaySystemRole = GameplaySystemRole::new("enemy-intentions", "game.ai");
pub const MOVEMENT: GameplaySystemRole = GameplaySystemRole::new("movement", "game.movement");
pub const COLLISION: GameplaySystemRole =
    GameplaySystemRole::new("obstacle-collision", "game.collision");
pub const COMBAT: GameplaySystemRole = GameplaySystemRole::new("combat", "game.combat");
pub const HEALTH: GameplaySystemRole = GameplaySystemRole::new("health", "game.health");
pub const PORTALS: GameplaySystemRole =
    GameplaySystemRole::new("scene-transitions", "game.portals");
pub const AUDIO: GameplaySystemRole = GameplaySystemRole::new("audio-events", "game.audio");

pub const FEEDBACK: GameplaySystemRole =
    GameplaySystemRole::new("interaction-feedback", "game.interaction-feedback");

pub const PLAYER_COMPONENT: &str = "player";

pub const MANIFEST: GameplayManifest = GameplayManifest {
    native_feature: "arpg",
    version: env!("CARGO_PKG_VERSION"),
    contribution: "arpg.presentation",
    systems: &[
        INPUT, AI, MOVEMENT, COLLISION, COMBAT, HEALTH, PORTALS, AUDIO, FEEDBACK,
    ],
};
