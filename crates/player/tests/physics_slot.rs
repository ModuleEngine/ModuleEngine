//! Same authored scene and query consumer under both stock native providers.
#![cfg(all(feature = "aabb-physics", feature = "rapier-physics"))]

use module_engine_core::{
    AuthoredObject, CompositionContext, ECS_OBJECT_DATA, ECS_TRANSFORM, EcsAccess,
    ExecutableSystem, GameInput, GameProject, GraphDocument, PhysicsHit, PhysicsPose, PhysicsQuery,
    PhysicsQueryError, PhysicsQueryFilter, PhysicsQueryResult, PhysicsShape, ResourceAccess,
    SdkIdentity, SystemContext, SystemDescriptor, SystemNode, SystemPort, SystemResource,
    SystemStage, Transform, WorldCommand, WorldKind, WorldObject, demo_document,
};
use module_engine_host::{GameHost, HostOptions, RenderMode};
use module_engine_player::{composition_for_features, native_features::installed_native_features};
use serde_json::{Value, json};
use std::{collections::BTreeSet, path::Path, time::Instant};

const ROOT: &str = env!("CARGO_MANIFEST_DIR");
const DT: f64 = 1. / 60.;
const AABB: &str = "physics.aabb";
const RAPIER: &str = "physics.rapier";
const BOX: &str = "physics.aabb.box";
const PROBE: &str = "fixture.physics_consumer";

fn node(id: &str, module: &str) -> SystemNode {
    let mut bindings = [("world".into(), "world".into())]
        .into_iter()
        .collect::<std::collections::BTreeMap<_, _>>();
    if module == RAPIER {
        bindings.insert("events".into(), "events".into());
    }
    SystemNode {
        id: id.into(),
        module: module.into(),
        params: Value::Null,
        bindings,
        after: vec![],
    }
}

fn nodes(doc: &mut GraphDocument) -> &mut Vec<SystemNode> {
    &mut doc.game.as_mut().unwrap().execution.stages[0].nodes
}

fn composition(features: &[&str]) -> CompositionContext {
    composition_for_features(
        Path::new(ROOT),
        &features.iter().copied().map(str::to_owned).collect(),
    )
    .unwrap()
}

fn pin(doc: &mut GraphDocument, composition: &CompositionContext) {
    let profile = doc.engine_lock.as_ref().unwrap().profile.clone();
    composition
        .capture_lock(doc, profile, Some(SdkIdentity::current()))
        .unwrap()
        .apply_to(doc);
}

fn fixture(provider: Option<&str>) -> GraphDocument {
    let mut doc = demo_document(WorldKind::Ecs);
    doc.custom_sources.clear();
    doc.root.nodes.retain(|node| {
        matches!(
            node.id.as_str(),
            "world" | "extract" | "renderer" | "viewport"
        )
    });
    doc.root
        .edges
        .retain(|edge| matches!(edge.from_node.as_str(), "world" | "extract" | "renderer"));
    doc.engine.enabled_modules.insert("world.ecs".into());

    let mut game = GameProject::empty();
    let scene = game.scenes.get_mut("empty").unwrap();
    for (id, translation, half_extents, kind, sensor) in [
        (1, [0., -0.5, 0.], [5., 0.5, 5.], "fixed", false),
        (2, [0., 2., 0.], [0.5; 3], "dynamic", false),
        (3, [3., 1., 0.], [0.5; 3], "fixed", true),
    ] {
        let mut object = AuthoredObject::new(WorldObject {
            id,
            parent: None,
            transform: Transform {
                translation,
                ..Default::default()
            },
            color: [200, 120, 50, 255],
        });
        object.components.insert(
            BOX.into(),
            json!({
                "kind": kind, "half_extents": half_extents, "sensor": sensor
            }),
        );
        object
            .components
            .insert("physics.rigid_body".into(), json!({"kind": kind}));
        object.components.insert(
            "physics.collider".into(),
            json!({
                "kind": "box", "half_extents": half_extents, "sensor": sensor
            }),
        );
        scene.objects.push(object);
    }
    game.execution.resources = [("world", "GameWorld"), ("events", "GameEvents")]
        .map(|(name, data_type)| SystemResource {
            name: name.into(),
            data_type: data_type.into(),
            external: true,
            initial: Value::Null,
        })
        .to_vec();
    game.execution.stages.push(SystemStage {
        name: "simulation".into(),
        nodes: provider
            .map(|module| node("physics", module))
            .into_iter()
            .collect(),
    });
    doc.game = Some(game);
    doc
}

fn host(doc: GraphDocument, composition: CompositionContext) -> Result<GameHost, String> {
    GameHost::build(
        doc,
        composition,
        HostOptions {
            asset_root: ROOT.into(),
            backend_root: None,
            compile_root: None,
            render: RenderMode::Headless {
                world_node: "world".into(),
            },
            services: Default::default(),
            script_runtimes: Default::default(),
            services_enabled: false,
        },
        None,
    )
}

fn ray(include_sensors: bool, exclude_object: Option<u64>) -> PhysicsQuery {
    PhysicsQuery::Ray {
        origin: [3., 4., 0.],
        direction: [0., -2., 0.],
        max_distance: 10.,
        filter: PhysicsQueryFilter {
            include_sensors,
            exclude_object,
        },
    }
}

#[derive(Default)]
struct Probe {
    reject: bool,
}

impl ExecutableSystem for Probe {
    fn step(&mut self, ctx: &mut SystemContext<'_>, state: &mut Value) -> Result<(), String> {
        self.reject = ctx.physics_queries_available() && ctx.input.values.contains_key("reject");
        if ctx.input.values.contains_key("replace-floor") && ctx.physics_queries_available() {
            let world = &mut ctx.world_mut("world")?.world;
            let mut floor = world.entity(1).unwrap();
            floor.object.transform.translation[0] = 100.;
            world.apply_commands(&[WorldCommand::Remove { id: 1 }])?;
            world.upsert_entity(floor)?;
        }
        let cast = PhysicsQuery::Cast {
            shape: PhysicsShape::Ball { radius: 0.25 },
            pose: PhysicsPose {
                position: [3., 4., 0.],
                rotation: [0.; 3],
            },
            direction: [0., -2., 0.],
            max_distance: 10.,
            filter: PhysicsQueryFilter::default(),
        };
        let overlap = PhysicsQuery::Overlap {
            shape: PhysicsShape::CapsuleY {
                half_height: 0.25,
                radius: 0.25,
            },
            pose: PhysicsPose {
                position: [3., 1., 0.],
                rotation: [0., 0., 0.5],
            },
            filter: PhysicsQueryFilter {
                include_sensors: true,
                ..Default::default()
            },
        };
        let invalid = PhysicsQuery::Ray {
            origin: [0.; 3],
            direction: [0.; 3],
            max_distance: 10.,
            filter: Default::default(),
        };
        *state = json!({
            "ray": ctx.query_physics(&ray(false, None)),
            "sensor": ctx.query_physics(&ray(true, None)),
            "excluded": ctx.query_physics(&ray(false, Some(1))),
            "cast": ctx.query_physics(&cast),
            "overlap": ctx.query_physics(&overlap),
            "invalid": ctx.query_physics(&invalid),
            "solid": ctx.is_solid_physics_obstacle(1),
        });
        Ok(())
    }

    fn commit_tick(&mut self) -> Result<(), String> {
        if self.reject {
            return Err("fixture rejects after the physics step".into());
        }
        Ok(())
    }
}

fn add_probe(doc: &mut GraphDocument, installed: CompositionContext) -> CompositionContext {
    let mut systems = installed.systems;
    systems
        .register_with_access(
            SystemDescriptor {
                id: PROBE.into(),
                state_schema: "fixture.physics_consumer/1".into(),
                components: vec![],
                ports: vec![SystemPort {
                    name: "world".into(),
                    data_type: "GameWorld".into(),
                    access: ResourceAccess::ReadWrite,
                }],
                requires: vec![],
            },
            EcsAccess {
                reads: &[
                    ECS_TRANSFORM,
                    ECS_OBJECT_DATA,
                    BOX,
                    "physics.rigid_body",
                    "physics.collider",
                ],
                writes: &[
                    ECS_TRANSFORM,
                    ECS_OBJECT_DATA,
                    BOX,
                    "physics.rigid_body",
                    "physics.collider",
                ],
            },
            |_| Ok(Box::new(Probe::default())),
        )
        .unwrap();
    nodes(doc).insert(0, node("before", PROBE));
    nodes(doc).push(node("after", PROBE));
    let installed = CompositionContext::new(installed.modules, systems).unwrap();
    pin(doc, &installed);
    installed
}

fn y(host: &GameHost) -> f32 {
    host.session.state().world.transform(2).unwrap().translation[1]
}

fn query(state: &Value, key: &str) -> Result<PhysicsQueryResult, PhysicsQueryError> {
    serde_json::from_value(state[key].clone()).unwrap()
}

fn assert_hit(state: &Value, key: &str, object: u64, distance: f32) {
    let PhysicsQueryResult::Hit(Some(PhysicsHit {
        object: id,
        distance: measured,
        position,
    })) = query(state, key).unwrap()
    else {
        panic!("expected a hit in {key}")
    };
    assert_eq!(id, object);
    assert!((measured - distance).abs() < 0.01, "{key}: {measured}");
    assert!(
        (position[1] - (4. - distance)).abs() < 0.01,
        "{key}: {position:?}"
    );
}

#[test]
fn mf71_slot_uses_both_native_routes_and_the_inactive_route() {
    let composed = composition(&["aabb-physics", "rapier-physics"]);
    let catalog = installed_native_features().unwrap();
    let frames = [
        (Some(AABB), &["aabb-physics"][..]),
        (Some(RAPIER), &["rapier-physics"][..]),
        (None, &[][..]),
    ];
    let mut scene = None;
    for (provider, features) in frames {
        let mut doc = fixture(provider);
        let authored_scene = &doc.game.as_ref().unwrap().scenes["empty"];
        if let Some(previous) = &scene {
            assert_eq!(previous, authored_scene);
        } else {
            scene = Some(authored_scene.clone());
        }
        pin(&mut doc, &composed);
        assert_eq!(
            catalog.select_document(&doc, &composed).unwrap(),
            features
                .iter()
                .copied()
                .chain(["ui"])
                .map(str::to_owned)
                .collect::<BTreeSet<_>>()
        );
        let installed = add_probe(&mut doc, composition(features));
        let mut game = host(doc.clone(), installed).unwrap();
        assert_eq!(
            game.physics_provider().map(|provider| provider.module),
            provider
        );
        let input = GameInput::default();
        for tick in 0..120 {
            assert_eq!(game.step(DT, &input).unwrap(), 1);
            if tick == 5 && provider.is_some() {
                assert!(y(&game) < 2.);
            }
        }
        let state = game.session.system_states();
        assert_eq!(
            query(&state["before"], "ray"),
            Err(PhysicsQueryError::Unavailable)
        );
        let after = &state["after"];
        if provider.is_some() {
            assert!((y(&game) - 0.5).abs() < 0.025, "{provider:?}: {}", y(&game));
            assert_hit(after, "ray", 1, 4.);
            assert_hit(after, "sensor", 3, 2.5);
            assert_hit(after, "cast", 1, 3.75);
            assert_eq!(
                query(after, "overlap"),
                Ok(PhysicsQueryResult::Overlap(vec![3]))
            );
            assert_eq!(query(after, "excluded"), Ok(PhysicsQueryResult::Hit(None)));
            assert!(matches!(
                query(after, "invalid"),
                Err(PhysicsQueryError::InvalidInput(_))
            ));
            assert_eq!(after["solid"], true);
        } else {
            assert_eq!(y(&game), 2.);
            assert_eq!(query(after, "ray"), Err(PhysicsQueryError::Unavailable));
            assert_eq!(after["solid"], false);
        }
        assert_eq!(game.accepted_document(), &doc);
    }
}

#[test]
fn mf71_slot_retries_a_late_rejection_and_filters_replaced_entities() {
    let mut doc = fixture(Some(AABB));
    let installed = add_probe(&mut doc, composition(&["aabb-physics"]));
    let mut reference = host(doc.clone(), installed.clone()).unwrap();
    let mut game = host(doc.clone(), installed).unwrap();
    let input = GameInput::default();
    for _ in 0..8 {
        assert_eq!(reference.step(DT, &input).unwrap(), 1);
        assert_eq!(game.step(DT, &input).unwrap(), 1);
    }
    let before = game.session.system_states();
    let reject = GameInput {
        values: [("reject".into(), json!(true))].into(),
        ..Default::default()
    };
    assert!(
        game.step(DT, &reject)
            .unwrap_err()
            .contains("fixture rejects")
    );
    assert_eq!(game.session.state().tick, 8);
    assert_eq!(y(&game), y(&reference));
    assert_eq!(game.session.system_states(), before);
    assert!(game.session.events().is_empty());

    assert_eq!(game.step(0., &input).unwrap(), 1);
    assert_eq!(reference.step(DT, &input).unwrap(), 1);
    for _ in 0..45 {
        assert_eq!(
            game.session.state().world.objects_snapshot(),
            reference.session.state().world.objects_snapshot()
        );
        assert_eq!(
            game.session.system_states(),
            reference.session.system_states()
        );
        game.step(DT, &input).unwrap();
        reference.step(DT, &input).unwrap();
    }
    let replace = GameInput {
        values: [("replace-floor".into(), json!(true))].into(),
        ..Default::default()
    };
    game.step(DT, &replace).unwrap();
    let state = game.session.system_states();
    assert_eq!(
        query(&state["after"], "ray"),
        Ok(PhysicsQueryResult::Hit(None))
    );
    assert_eq!(state["after"]["solid"], false);
    assert_eq!(game.accepted_document(), &doc);
}

#[test]
fn mf71_slot_rejects_wrong_installation_pins_and_unsupported_candidates() {
    let installed = composition(&["aabb-physics", "rapier-physics"]);
    let mut doc = fixture(Some(AABB));
    pin(&mut doc, &installed);

    let absent = host(doc.clone(), composition(&["rapier-physics"]))
        .err()
        .expect("AABB absent");
    assert!(absent.contains(AABB), "{absent}");
    let mut unpinned = doc.clone();
    unpinned
        .engine_lock
        .as_mut()
        .unwrap()
        .component_schemas
        .get_mut(BOX)
        .unwrap()
        .version = "2".into();
    let stale = host(unpinned, installed.clone())
        .err()
        .expect("wrong schema");
    assert!(stale.contains(BOX), "{stale}");

    let mut both = doc.clone();
    nodes(&mut both).push(node("another-step", RAPIER));
    let error = installed
        .systems
        .validate(&both.game.as_ref().unwrap().execution)
        .unwrap_err();
    assert!(error.contains("one physics.step@1 provider"), "{error}");

    let mut game = host(doc.clone(), installed).unwrap();
    let pose = y(&game);
    let mut rotated = doc.clone();
    rotated
        .game
        .as_mut()
        .unwrap()
        .scenes
        .get_mut("empty")
        .unwrap()
        .objects[1]
        .object
        .transform
        .rotation[2] = 0.2;
    let unsupported = game.sync_document(&rotated).unwrap_err();
    assert!(
        unsupported.contains("unrotated scene root"),
        "{unsupported}"
    );
    assert_eq!(game.accepted_document(), &doc);
    assert_eq!(y(&game), pose);
}

#[test]
fn mf71_slot_sweeps_fast_boxes_and_rejects_initial_penetration() {
    let installed = composition(&["aabb-physics"]);
    let mut doc = fixture(Some(AABB));
    doc.game
        .as_mut()
        .unwrap()
        .scenes
        .get_mut("empty")
        .unwrap()
        .objects[1]
        .components
        .get_mut(BOX)
        .unwrap()["linear_velocity"] = json!([60., -600., 0.]);
    pin(&mut doc, &installed);
    let mut game = host(doc.clone(), installed.clone()).unwrap();
    let input = GameInput::default();
    for x in [1., 2.] {
        assert_eq!(game.step(DT, &input).unwrap(), 1);
        assert_eq!(
            game.session.state().world.transform(2).unwrap().translation,
            [x, 0.5, 0.]
        );
    }

    doc.game
        .as_mut()
        .unwrap()
        .scenes
        .get_mut("empty")
        .unwrap()
        .objects[1]
        .object
        .transform
        .translation[1] = -0.25;
    let mut blocked = host(doc.clone(), installed).unwrap();
    let before = blocked.session.state().world.objects_snapshot();
    assert!(
        blocked
            .step(DT, &input)
            .unwrap_err()
            .contains("starts inside fixed box 1")
    );
    assert_eq!(blocked.session.state().tick, 0);
    assert_eq!(blocked.session.state().world.objects_snapshot(), before);
    assert_eq!(blocked.accepted_document(), &doc);
}

#[test]
fn mf71_slot_headless_tick_cost() {
    let input = GameInput::default();
    for (provider, feature) in [(AABB, "aabb-physics"), (RAPIER, "rapier-physics")] {
        let installed = composition(&[feature]);
        let mut doc = fixture(Some(provider));
        pin(&mut doc, &installed);
        let mut game = host(doc, installed).unwrap();
        for _ in 0..120 {
            assert_eq!(game.step(DT, &input).unwrap(), 1);
        }
        let mut samples = Vec::with_capacity(1000);
        for _ in 0..1000 {
            let start = Instant::now();
            let ticks = game.step(DT, &input).unwrap();
            samples.push(start.elapsed().as_secs_f64() * 1000.);
            assert_eq!(ticks, 1);
        }
        samples.sort_unstable_by(f64::total_cmp);
        println!(
            "{provider} headless CPU ms/tick median={:.6} p95={:.6} n={}",
            samples[500],
            samples[949],
            samples.len()
        );
    }
}
