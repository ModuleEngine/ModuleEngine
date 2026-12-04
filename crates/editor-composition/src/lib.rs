//! Application assembly. Generic Editor code consumes these source registrations.
use module_engine_game_ui::authoring::AuthoringRegistry;
use std::sync::OnceLock;

// BEGIN native packages: editor table
#[cfg(feature = "arpg")]
pub use module_engine_arpg as arpg;
#[cfg(feature = "g1")]
pub use module_engine_g1 as g1;
#[cfg(feature = "puzzle")]
pub use module_engine_project_puzzle as puzzle;
#[cfg(feature = "arpg")]
pub use module_engine_two_arenas as two_arenas;

type AuthoringInstaller = fn(&mut AuthoringRegistry) -> Result<(), String>;
#[rustfmt::skip]
const STOCK_AUTHORING: &[(AuthoringInstaller, &str)] = &[
    #[cfg(all(feature = "arpg", feature = "rapier-physics"))]
    (
        two_arenas::authoring::install,
        "Unique example registrations",
    ),
    #[cfg(all(feature = "arpg", not(feature = "rapier-physics")))]
    (
        two_arenas::authoring::install_without_physics,
        "Unique example registrations",
    ),
    #[cfg(feature = "puzzle")]
    (puzzle::authoring::install, "Unique puzzle registrations"),
    #[cfg(feature = "g1")]
    (g1::editor_ui::install, "Unique G1 registrations"),
];
// END native packages: editor table

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ProjectTemplate(pub &'static str);
#[allow(non_upper_case_globals)]
impl ProjectTemplate {
    pub const Empty: Self = Self("empty");
    pub const TwoArenas: Self = Self("two-arenas");
    pub const Puzzle: Self = Self("puzzle");
    pub const G1: Self = Self("g1");

    /// Resolve the built-in empty project or an installed source contribution.
    pub fn resolve(id: &str) -> Result<Self, String> {
        if id == Self::Empty.0 {
            return Ok(Self::Empty);
        }
        Ok(Self(authoring().template(id)?.id))
    }

    pub fn installed(self) -> bool {
        self == Self::Empty || authoring().template(self.0).is_ok()
    }
}

pub fn authoring() -> &'static AuthoringRegistry {
    static REGISTRY: OnceLock<AuthoringRegistry> = OnceLock::new();
    REGISTRY.get_or_init(|| {
        let mut registry = AuthoringRegistry::default();
        let mut context = module_engine_player::InstallContext::Authoring(&mut registry);
        for &(install, diagnostic) in STOCK_AUTHORING {
            context.install_authoring(install).expect(diagnostic);
        }
        assert!(
            registry.template(ProjectTemplate::Empty.0).is_err(),
            "Authoring providers may not replace the built-in empty template"
        );
        registry
    })
}

/// Stock data used by the historical migration proof. The Editor drives the
/// migration, host and export through their normal paths.
#[cfg(feature = "verification")]
pub mod profile_verification {
    use super::ProjectTemplate;
    use module_engine_core::{GameInput, GraphDocument, SystemRegistry};
    use std::collections::BTreeMap;

    type EffectiveValues =
        fn(&GraphDocument, bool, &SystemRegistry) -> Result<BTreeMap<String, bool>, String>;

    pub struct Fixtures {
        pub source: ProjectTemplate,
        pub comparison: ProjectTemplate,
        pub comparison_empty_assets: bool,
        pub controller_source: &'static str,
        pub effective_values: EffectiveValues,
        pub prepare_controller:
            fn(&mut GraphDocument, &SystemRegistry) -> Result<Controller, String>,
    }

    pub struct Controller {
        pub input: GameInput,
        pub object: u64,
        pub color: [u8; 4],
        pub interaction_event: &'static str,
        pub interaction_field: &'static str,
        pub interaction_value: &'static str,
        pub native_event: &'static str,
        pub counter: &'static str,
    }

    pub fn fixtures() -> Result<Fixtures, String> {
        #[cfg(all(feature = "arpg", feature = "puzzle"))]
        {
            Ok(Fixtures {
                source: ProjectTemplate::TwoArenas,
                comparison: ProjectTemplate::Puzzle,
                comparison_empty_assets: true,
                controller_source: "game-controller",
                effective_values,
                prepare_controller,
            })
        }
        #[cfg(not(all(feature = "arpg", feature = "puzzle")))]
        Err("Engine profile verification requires the ARPG and Puzzle fixtures".into())
    }

    #[cfg(all(feature = "arpg", feature = "puzzle"))]
    fn effective_values(
        document: &GraphDocument,
        legacy_defaults: bool,
        systems: &SystemRegistry,
    ) -> Result<BTreeMap<String, bool>, String> {
        let mut values = BTreeMap::new();
        let game = document
            .game
            .as_ref()
            .ok_or("ARPG legacy source has no authored game")?;
        for (scene, authored_scene) in &game.scenes {
            let entities = if legacy_defaults {
                game.resolve_scene(scene)?
            } else {
                game.resolve_scene_with_registry(scene, systems)?
            };
            for entity in entities {
                if let Some(boss) = entity.components.get("boss") {
                    let authored = authored_scene
                        .objects
                        .iter()
                        .find(|object| object.object.id == entity.object.id)
                        .ok_or("Resolved boss has no authored object")?;
                    let value = if legacy_defaults {
                        authored
                            .overrides
                            .get("boss.victory_on_death")
                            .and_then(|value| value.as_bool())
                            .or_else(|| {
                                boss.get("victory_on_death")
                                    .and_then(|value| value.as_bool())
                            })
                            .unwrap_or(true)
                    } else {
                        boss.get("victory_on_death")
                            .and_then(|value| value.as_bool())
                            .ok_or("Migrated boss has no explicit effective rule")?
                    };
                    values.insert(format!("{scene}/{}", entity.object.id), value);
                }
            }
        }
        Ok(values)
    }

    #[cfg(all(feature = "arpg", feature = "puzzle"))]
    fn prepare_controller(
        diagnostic: &mut GraphDocument,
        systems: &SystemRegistry,
    ) -> Result<Controller, String> {
        let game = diagnostic
            .game
            .as_mut()
            .ok_or("Migrated ARPG project missing")?;
        let entry = game.entry_scene.clone();
        let resolved = game.resolve_scene_with_registry(&entry, systems)?;
        let player = resolved
            .iter()
            .find(|entity| entity.components.contains_key("player"))
            .ok_or("Legacy ARPG fixture has no player")?;
        if player.object.id != 1 {
            return Err("Known legacy game-controller fixture expects player ID1".into());
        }
        let team = player
            .components
            .get("actor")
            .and_then(|actor| actor.get("team"))
            .and_then(|value| value.as_str())
            .ok_or("Legacy player team missing")?;
        let target = resolved
            .iter()
            .find(|entity| {
                entity
                    .components
                    .get("actor")
                    .and_then(|actor| actor.get("team"))
                    .and_then(|value| value.as_str())
                    .is_some_and(|other| other != team)
                    && entity.components.contains_key("health")
            })
            .ok_or("Legacy ARPG fixture has no enemy")?
            .object
            .id;
        let enemies = resolved
            .iter()
            .filter(|entity| entity.components.contains_key("ai"))
            .map(|entity| entity.object.id)
            .collect::<Vec<_>>();
        for prefab in game.prefabs.values_mut() {
            prefab.components.remove("ai");
            prefab.components.remove("obstacle");
        }
        let target_position = [0., 0.45, -0.8];
        for (index, object) in game
            .scenes
            .get_mut(&entry)
            .ok_or("Entry scene missing")?
            .objects
            .iter_mut()
            .enumerate()
        {
            object.components.remove("obstacle");
            if enemies.contains(&object.object.id) {
                object.components.remove("ai");
                object.object.transform.translation = [1000. + index as f32 * 3., 0.45, 1000.];
            }
            if object.object.id == 1 {
                object.object.transform.translation = [0., 0.45, 0.];
            }
            if object.object.id == target {
                object.object.transform.translation = target_position;
            }
        }

        Ok(Controller {
            input: super::arpg::ArpgInput {
                aim_world: target_position,
                attack: true,
                interact: true,
                ..Default::default()
            }
            .into_input(),
            object: 1,
            color: [250, 180, 75, 255],
            interaction_event: "Sound",
            interaction_field: "cue",
            interaction_value: "hit",
            native_event: "Hit",
            counter: "hits",
        })
    }
}
