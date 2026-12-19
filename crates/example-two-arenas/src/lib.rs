//! The concrete Two Arenas example project, composed from reusable ARPG rules.
use module_engine_arpg::manifest::{AUDIO, COLLISION, PLAYER_COMPONENT};
use module_engine_core::{GameProject, GraphDocument, SystemNode, SystemStage};
use serde_json::json;
use std::collections::BTreeMap;

pub mod content;

#[cfg(test)]
mod acceptance;

/// Build the example's scenes, templates and goals with the reusable ARPG schedule.
pub fn demo_project() -> GameProject {
    content::build_project(module_engine_arpg::gameplay_schedule())
}

/// Add this project's content to a supplied engine graph and settings.
/// The caller selects/configures the renderer; this package has no Vulkan dependency.
pub fn document(mut document: GraphDocument) -> GraphDocument {
    document.root.nodes.retain(|n| {
        !matches!(
            n.module.as_str(),
            "custom.rust" | "clock.time" | "scalar.value"
        )
    });
    let ids = document
        .root
        .nodes
        .iter()
        .map(|n| n.id.clone())
        .collect::<std::collections::BTreeSet<_>>();
    document
        .root
        .edges
        .retain(|e| ids.contains(&e.from_node) && ids.contains(&e.to_node));
    document.custom_sources.clear();
    let mut game = demo_project();
    let source = install_controller(&mut game);
    document
        .custom_sources
        .insert("game-controller".into(), source);
    document.name = "ModuleEngine / Two arenas".into();
    document.game = Some(game);
    document
}

fn install_controller(game: &mut GameProject) -> String {
    let player_id = game.scenes[&game.entry_scene]
        .objects
        .iter()
        .find(|object| object.components.contains_key(PLAYER_COMPONENT))
        .expect("Two Arenas needs its authored player")
        .object
        .id;
    for scene in game.scenes.values_mut() {
        let player = scene
            .objects
            .iter_mut()
            .find(|object| object.components.contains_key(PLAYER_COMPONENT))
            .expect("Two Arenas needs its carried player in both scenes");
        assert_eq!(
            player.object.id, player_id,
            "The carried player keeps its ID"
        );
        player.components.insert(
            "mesh".into(),
            json!({"path":"assets/models/demo_crystal.glb"}),
        );
    }
    let audio_instance = AUDIO
        .required_instance(&game.execution)
        .expect("Two Arenas needs its audio-events stage")
        .2
        .id
        .clone();
    game.execution.stages.push(SystemStage {
        name: "Custom game logic".into(),
        nodes: vec![SystemNode {
            id: "game-controller".into(),
            module: "custom.rust.update".into(),
            params: json!({"source_id":"game-controller"}),
            bindings: BTreeMap::from([
                ("world".into(), "world".into()),
                ("input".into(), "input".into()),
                ("events".into(), "events".into()),
            ]),
            after: vec![audio_instance],
        }],
    });
    controller_source(player_id)
}

fn controller_source(player_id: u64) -> String {
    r#"// module-engine-inputs: {}
// module-engine-state: {"schema":"game.counter.v1","initial":{"ticks":0,"hits":0}}
fn update(ctx: &mut ScriptContext) {
    let ticks = ctx.state["ticks"].as_u64().unwrap_or(0) + 1;
    let hits = ctx.state["hits"].as_u64().unwrap_or(0)
        + ctx.events.iter().filter(|event| event.get("Hit").is_some()).count() as u64;
    ctx.state["ticks"] = serde_json::json!(ticks);
    ctx.state["hits"] = serde_json::json!(hits);
    if ctx.input["interact"].as_bool() == Some(true) {
        ctx.set_color(__PLAYER_ID__, [250, 180, 75, 255]);
        ctx.emit_event(serde_json::json!({"Sound":{"cue":"hit","object":__PLAYER_ID__}}));
    }
}
"#
    .replace("__PLAYER_ID__", &player_id.to_string())
}

/// Derive the same controller bytes from the actual authored player role,
/// without changing the game or relying on a source/node name. Missing or
/// ambiguous players decline the asset-free proof rather than guessing.
#[cfg(feature = "ui")]
fn controller_source_for_project(game: &GameProject) -> Option<String> {
    fn sole_player(scene: &module_engine_core::AuthoredScene) -> Option<u64> {
        let mut players = scene
            .objects
            .iter()
            .filter(|object| object.components.contains_key(PLAYER_COMPONENT));
        let player = players.next()?.object.id;
        players.next().is_none().then_some(player)
    }
    let player = sole_player(game.scenes.get(&game.entry_scene)?)?;
    game.scenes
        .values()
        .all(|scene| sole_player(scene) == Some(player))
        .then(|| controller_source(player))
}

/// Create the stock authored template with the optional Rapier capability selected.
/// The caller supplies a composition with the physics module installed.
pub fn document_with_rapier(base: GraphDocument) -> GraphDocument {
    let mut document = document(base);
    let game = document.game.as_mut().expect("Two Arenas content");
    insert_rapier(game);
    document
}

fn insert_rapier(game: &mut GameProject) {
    let (collision, node, _) = COLLISION
        .required_instance(&game.execution)
        .expect("Two Arenas needs its obstacle collision stage");
    let stages = &mut game.execution.stages;
    let after_movement = std::mem::replace(
        &mut stages[collision].nodes[node].after,
        vec!["physics".into()],
    );
    stages.insert(
        collision,
        SystemStage {
            name: "Physics".into(),
            nodes: vec![SystemNode {
                id: "physics".into(),
                module: "physics.rapier".into(),
                params: json!({}),
                bindings: [
                    ("world".into(), "world".into()),
                    ("events".into(), "events".into()),
                ]
                .into(),
                after: after_movement,
            }],
        },
    );
    for scene in game.scenes.values_mut() {
        for obstacle in scene
            .objects
            .iter_mut()
            .filter(|object| object.components.contains_key("obstacle"))
        {
            obstacle.components.insert(
                "physics.collider".into(),
                json!({"half_extents": obstacle.object.transform.scale}),
            );
        }
    }
}

/// Convenience for callers explicitly importing this example project.
pub trait ProjectExt {
    fn demo() -> Self;
}
impl ProjectExt for GameProject {
    fn demo() -> Self {
        demo_project()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use module_engine_core::ExecutionGraph;

    #[test]
    fn project_document_preserves_engine_settings_and_supplies_its_own_content() {
        let mut base = module_engine_core::demo_document(module_engine_core::WorldKind::Ecs);
        base.engine.initialized = true;
        base.project
            .parameters
            .insert("example.setting".into(), json!(0.7));
        base.shader_sources
            .insert("engine-owned".into(), "retained source".into());
        base.asset_manifest = json!({"engine-owned":"retained metadata"});
        base.module_versions
            .insert("world.ecs".into(), env!("CARGO_PKG_VERSION").into());
        let engine_nodes = base.root.nodes[..4].to_vec();
        let engine_edges = base.root.edges[..3].to_vec();
        let output = document(base.clone());
        assert_eq!(output.root.nodes, engine_nodes);
        assert_eq!(output.root.edges, engine_edges);
        assert_eq!(output.engine, base.engine);
        assert_eq!(output.project, base.project);
        assert_eq!(output.properties, base.properties);
        assert_eq!(output.shader_sources, base.shader_sources);
        assert_eq!(output.asset_manifest, base.asset_manifest);
        assert_eq!(output.module_versions, base.module_versions);
        assert_eq!(output.name, "ModuleEngine / Two arenas");
        assert_eq!(output.custom_sources.len(), 1);
        let source = &output.custom_sources["game-controller"];
        assert_eq!(source.lines().next(), Some("// module-engine-inputs: {}"));
        assert!(source.contains("game.counter.v1"));
        assert!(source.contains("ctx.events.iter().filter(|event| event.get(\"Hit\").is_some())"));
        assert!(source.contains("ctx.set_color(1, [250, 180, 75, 255])"));
        let game = output.game.unwrap();
        for scene in game.scenes.values() {
            let player = scene
                .objects
                .iter()
                .find(|entity| entity.components.contains_key(PLAYER_COMPONENT))
                .unwrap();
            assert_eq!(
                player.components["mesh"]["path"],
                json!("assets/models/demo_crystal.glb")
            );
        }
        let controller = &game.execution.stages.last().unwrap().nodes[0];
        assert_eq!(controller.id, "game-controller");
        assert_eq!(controller.params["source_id"], json!("game-controller"));
        assert_eq!(
            controller.after,
            [AUDIO
                .required_instance(&game.execution)
                .unwrap()
                .2
                .id
                .clone()]
        );
    }

    #[test]
    fn renamed_systems_and_player_id_keep_the_template_hooks() {
        let mut game = demo_project();
        let (_, _, audio) = AUDIO.required_instance(&game.execution).unwrap();
        let audio_id = audio.id.clone();
        let (collision_stage, collision_node, _) =
            COLLISION.required_instance(&game.execution).unwrap();
        let movement = game.execution.stages[collision_stage].nodes[collision_node]
            .after
            .clone();
        for stage in &mut game.execution.stages {
            for node in &mut stage.nodes {
                node.id = format!("renamed-{}", node.id);
                for dependency in &mut node.after {
                    *dependency = format!("renamed-{dependency}");
                }
            }
        }
        for scene in game.scenes.values_mut() {
            let player = scene
                .objects
                .iter_mut()
                .find(|object| object.components.contains_key(PLAYER_COMPONENT))
                .unwrap();
            player.object.id = 51;
            let prop = module_engine_core::AuthoredObject::new(module_engine_core::WorldObject {
                id: 1,
                parent: None,
                transform: Default::default(),
                color: [255; 4],
            });
            scene.objects.insert(0, prop);
        }
        let script = install_controller(&mut game);
        assert!(script.contains("ctx.set_color(51,"));
        assert!(script.contains(r#""object":51"#));
        for scene in game.scenes.values() {
            let player = scene
                .objects
                .iter()
                .find(|object| object.object.id == 51)
                .unwrap();
            assert!(player.components.contains_key("mesh"));
            assert!(!scene.objects[0].components.contains_key("mesh"));
        }
        let controller = &game.execution.stages.last().unwrap().nodes[0];
        assert_eq!(controller.after, [format!("renamed-{audio_id}")]);
        insert_rapier(&mut game);
        let physics = &game.execution.stages[collision_stage].nodes[0];
        assert_eq!(
            physics.after,
            movement
                .iter()
                .map(|id| format!("renamed-{id}"))
                .collect::<Vec<_>>()
        );
        let collision = COLLISION.required_instance(&game.execution).unwrap().2;
        assert_eq!(
            collision.after.as_slice(),
            std::slice::from_ref(&physics.id)
        );
    }

    #[test]
    fn example_content_uses_the_supplied_schedule_and_round_trips() {
        let schedule = ExecutionGraph::default();
        let project = content::build_project(schedule.clone());
        assert_eq!(project.execution, schedule);
        let restored: GameProject =
            serde_json::from_str(&serde_json::to_string(&project).unwrap()).unwrap();
        assert_eq!(restored, project);
    }

    #[test]
    fn complete_example_validates_against_the_reusable_arpg_contracts() {
        let project = demo_project();
        project
            .validate_with_registry(&module_engine_arpg::registry())
            .unwrap();
        let arena = project
            .resolve_scene_with_registry("arena", &module_engine_arpg::registry())
            .unwrap();
        assert_eq!(
            arena
                .iter()
                .filter(|entity| entity.components.contains_key("ai"))
                .count(),
            20
        );
        let boss = project
            .resolve_scene_with_registry("boss", &module_engine_arpg::registry())
            .unwrap();
        assert_eq!(
            boss.iter()
                .filter(
                    |entity| entity.components.get("boss").is_some_and(|settings| {
                        settings
                            .get("victory_on_death")
                            .and_then(|flag| flag.as_bool())
                            == Some(true)
                    })
                )
                .count(),
            1
        );
    }
}
#[cfg(feature = "ui")]
pub mod authoring;

#[cfg(feature = "verification")]
pub mod verification;

#[cfg(test)]
mod motion_collisions;
