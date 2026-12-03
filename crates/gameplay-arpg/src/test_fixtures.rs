//! Small authored encounters for the reusable rule tests.
use crate::{gameplay_schedule, manifest::PLAYER_COMPONENT};
use module_engine_core::{
    AuthoredObject, AuthoredScene, GameProject, Prefab, Transform, WorldObject,
};
use serde_json::json;
use std::collections::BTreeMap;

fn object(id: u64, translation: [f32; 3], scale: [f32; 3], color: [u8; 4]) -> AuthoredObject {
    AuthoredObject::new(WorldObject {
        id,
        parent: None,
        transform: Transform {
            translation,
            scale,
            ..Default::default()
        },
        color,
    })
}

pub(crate) fn demo_project() -> GameProject {
    let mut player = object(1, [0., 0., 5.], [0.35, 0.7, 0.35], [70, 170, 245, 255]);
    player.components = BTreeMap::from([
        (PLAYER_COMPONENT.into(), json!({})),
        ("persistent".into(), json!({})),
        (
            "actor".into(),
            json!({"team":"player","radius":0.35,"speed":6.}),
        ),
        ("health".into(), json!({"maximum":100.,"current":100.})),
        (
            "melee".into(),
            json!({"range":2.2,"damage":28.,"cooldown":0.35,"arc":1.9,"duration":0.12,"windup":0.}),
        ),
    ]);

    let mut wall = object(1002, [8., 0.5, 0.], [0.2, 1., 8.], [95, 104, 119, 255]);
    wall.components
        .insert("obstacle".into(), json!({"half_extents":[0.2,8.]}));
    let mut portal = object(1100, [0., 0., -7.2], [1.4, 0.08, 0.5], [60, 190, 140, 255]);
    portal.components.insert(
        "portal".into(),
        json!({
            "scene":"boss","radius":1.1,"requires_clear":true,"spawn":[0.,0.,5.]
        }),
    );

    let enemy = Prefab {
        color: [190, 80, 85, 255],
        components: BTreeMap::from([
            (
                "actor".into(),
                json!({"team":"enemy","radius":0.36,"speed":2.1}),
            ),
            ("health".into(), json!({"maximum":36.,"current":36.})),
            ("ai".into(), json!({"kind":"chase","aggro_radius":14.})),
            (
                "melee".into(),
                json!({"range":1.2,"damage":7.,"cooldown":1.25,"arc":1.5,"duration":0.15,"windup":0.4}),
            ),
        ]),
    };
    let mut arena = vec![player.clone(), wall, portal];
    arena.extend((10..14).enumerate().map(|(index, id)| {
        let mut object = object(
            id,
            [-5. + index as f32 * 2.4, 0., -5.],
            [0.3, 0.45, 0.3],
            enemy.color,
        );
        object.prefab = Some("target".into());
        object
    }));

    let mut boss = object(100, [0., 0., -3.], [0.9, 1.2, 0.9], [150, 65, 210, 255]);
    boss.components = BTreeMap::from([
        (
            "actor".into(),
            json!({"team":"enemy","radius":0.9,"speed":1.6}),
        ),
        ("health".into(), json!({"maximum":400.,"current":400.})),
        ("ai".into(), json!({"kind":"boss","aggro_radius":20.})),
        ("boss".into(), json!({"victory_on_death":true})),
        (
            "melee".into(),
            json!({"range":3.,"damage":30.,"cooldown":2.2,"arc":6.3,"duration":0.1,"windup":1.}),
        ),
    ]);

    GameProject {
        entry_scene: "arena".into(),
        scenes: BTreeMap::from([
            (
                "arena".into(),
                AuthoredScene {
                    name: "Rule encounter".into(),
                    objects: arena,
                },
            ),
            (
                "boss".into(),
                AuthoredScene {
                    name: "Rule boss".into(),
                    objects: vec![player, boss],
                },
            ),
        ]),
        prefabs: BTreeMap::from([("target".into(), enemy)]),
        execution: gameplay_schedule(),
        audio_cues: ["attack", "hit", "death", "victory"]
            .into_iter()
            .map(|cue| (cue.into(), format!("assets/audio/{cue}.wav")))
            .collect(),
        ..GameProject::empty()
    }
}
