//! Test fixtures and native step timing used by the integration acceptance.
use super::{
    BODY, COLLIDER, JOINT, MODULE_ID, SystemDescriptor, SystemRegistry, install_with,
    schema::{BodySpec, ColliderKind, ColliderSpec},
    simulation,
};
use module_engine_core::{
    AuthoredObject, AuthoredScene, EcsWorld, ExecutableSystem, ExecutionGraph, GameProject,
    GameSession, SystemContext, SystemNode, SystemResource, SystemStage, Transform, WorldObject,
};
use serde_json::{Value, json};
use std::{
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::Instant,
};

pub const BALL: u64 = 9_007_199_254_740_993;
pub const FLOOR: u64 = 100;
pub(super) const SENSOR: u64 = 101;
pub(super) const ANCHOR: u64 = 10;
pub(super) const SUSPENDED: u64 = 11;
pub(super) const MOVER: u64 = 12;

pub fn authored(id: u64, position: [f32; 3], components: &[(&str, Value)]) -> AuthoredObject {
    AuthoredObject {
        object: WorldObject {
            id,
            parent: None,
            transform: Transform {
                translation: position,
                ..Default::default()
            },
            color: [180, 210, 245, 255],
        },
        name: Default::default(),
        prefab: None,
        components: components
            .iter()
            .map(|(key, value)| ((*key).into(), value.clone()))
            .collect(),
        overrides: Default::default(),
        references: Default::default(),
    }
}

pub fn node(id: &str) -> SystemNode {
    SystemNode {
        id: id.into(),
        module: id.into(),
        params: Value::Null,
        bindings: Default::default(),
        after: vec![],
    }
}

pub fn physics_node() -> SystemNode {
    let mut system = node(MODULE_ID);
    system.bindings = [
        ("world".into(), "world".into()),
        ("events".into(), "events".into()),
    ]
    .into();
    system
}

pub fn fixture(nodes: Vec<SystemNode>) -> GameProject {
    let objects = vec![
        authored(
            FLOOR,
            [0., -0.25, 0.],
            &[(COLLIDER, json!({"half_extents":[8., 0.25, 8.]}))],
        ),
        authored(
            BALL,
            [0., 2., 0.],
            &[
                (BODY, json!({})),
                (
                    COLLIDER,
                    json!({"kind":"ball","radius":0.3,"extra":{"authored":null}}),
                ),
            ],
        ),
        authored(
            SENSOR,
            [0., 1.1, 0.],
            &[(
                COLLIDER,
                json!({"sensor":true,"half_extents":[0.5,0.12,0.5]}),
            )],
        ),
        authored(ANCHOR, [-2., 1., 0.], &[(BODY, json!({"kind":"fixed"}))]),
        authored(
            SUSPENDED,
            [-2., 2., 0.],
            &[
                (BODY, json!({})),
                (COLLIDER, json!({"kind":"capsule_y"})),
                (JOINT, json!({"target":ANCHOR, "target_anchor":[0.,1.,0.]})),
            ],
        ),
        authored(
            MOVER,
            [4., 0.7, 0.],
            &[
                (BODY, json!({"kind":"kinematic"})),
                (COLLIDER, json!({"half_extents":[0.2,0.2,0.2]})),
            ],
        ),
    ];
    let resources = [
        ("world", "GameWorld"),
        ("events", "GameEvents"),
        ("input", "GameInput"),
    ]
    .into_iter()
    .map(|(name, data_type)| SystemResource {
        name: name.into(),
        data_type: data_type.into(),
        external: true,
        initial: Value::Null,
    })
    .collect();
    GameProject {
        entry_scene: "fixture".into(),
        scenes: [(
            "fixture".into(),
            AuthoredScene {
                name: "Physics fixture".into(),
                objects,
            },
        )]
        .into(),
        execution: ExecutionGraph {
            resources,
            stages: vec![SystemStage {
                name: "Fixture".into(),
                nodes,
            }],
        },
        player_preferences: None,
        scene_assets: Default::default(),
        audio_cues: Default::default(),
        prefabs: Default::default(),
    }
}

pub fn register(
    registry: &mut SystemRegistry,
    id: &str,
    factory: impl Fn(&Value) -> Result<Box<dyn ExecutableSystem>, String> + Send + Sync + 'static,
) {
    registry
        .register(
            SystemDescriptor {
                id: id.into(),
                state_schema: format!("{id}/1"),
                components: vec![],
                ports: vec![],
                requires: vec![],
            },
            factory,
        )
        .unwrap();
}

struct LateReject(Arc<AtomicBool>);
impl ExecutableSystem for LateReject {
    fn step(&mut self, _: &mut SystemContext<'_>, _: &mut Value) -> Result<(), String> {
        Ok(())
    }

    fn commit_tick(&mut self) -> Result<(), String> {
        if self.0.swap(false, Ordering::Relaxed) {
            return Err("fixture late physics rejection".into());
        }
        Ok(())
    }
}

pub fn register_reject(registry: &mut SystemRegistry, flag: Arc<AtomicBool>) -> SystemNode {
    let id = "fixture.reject";
    register(registry, id, move |_| {
        Ok(Box::new(LateReject(flag.clone())))
    });
    node(id)
}

pub fn captures(session: &GameSession) -> Value {
    let state = session.state();
    json!({"tick": state.tick, "scene": state.scene,
        "entities": state.world.entities_snapshot(), "events": session.events()})
}

/// Register the real solver with a per-step timer for the scored CCD fixture.
pub fn install_timed(
    registry: &mut SystemRegistry,
    samples: Arc<Mutex<Vec<u128>>>,
) -> Result<(), String> {
    install_with(registry, move |params| {
        Ok(Box::new(TimedStep {
            inner: simulation::RapierStep::new(params)?,
            samples: samples.clone(),
        }))
    })
}

struct TimedStep {
    inner: simulation::RapierStep,
    samples: Arc<Mutex<Vec<u128>>>,
}

impl ExecutableSystem for TimedStep {
    fn accesses_module_data(&self) -> bool {
        self.inner.accesses_module_data()
    }
    fn step(&mut self, ctx: &mut SystemContext<'_>, state: &mut Value) -> Result<(), String> {
        let start = Instant::now();
        let result = self.inner.step(ctx, state);
        let elapsed = start.elapsed().as_nanos();
        self.samples.lock().unwrap().push(elapsed);
        result
    }
    fn commit_tick(&mut self) -> Result<(), String> {
        self.inner.commit_tick()
    }
    fn rollback_tick(&mut self) -> Result<(), String> {
        self.inner.rollback_tick()
    }
}

pub fn ccd_projectile_components() -> [(&'static str, Value); 2] {
    [
        (
            BODY,
            json!(BodySpec {
                gravity_scale: 0.0,
                linear_velocity: [0., 0., -28.],
                ccd: true,
                mass: 0.015,
                ..Default::default()
            }),
        ),
        (
            COLLIDER,
            json!(ColliderSpec {
                kind: ColliderKind::Ball,
                radius: 0.085,
                friction: 0.0,
                ..Default::default()
            }),
        ),
    ]
}

/// Read the accepted native body column in the CCD rollback fixture.
pub fn typed_body_velocity(world: &EcsWorld, object: u64) -> Option<[f32; 3]> {
    world
        .typed_component::<BodySpec>(object)
        .map(|body| body.linear_velocity)
}

/// Read the accepted native collider column in the CCD rollback fixture.
pub fn typed_collider_half_extents(world: &EcsWorld, object: u64) -> Option<[f32; 3]> {
    world
        .typed_component::<ColliderSpec>(object)
        .map(|collider| collider.half_extents)
}

/// Observe actual solver velocity after each attempted step without modifying it.
/// Rejected attempts remain in this diagnostic trace; callers inspect the last
/// accepted/retried observation rather than treating this as solver state.
pub fn install_velocity_probe(
    registry: &mut SystemRegistry,
    object: u64,
    samples: Arc<Mutex<Vec<[f32; 3]>>>,
) -> Result<(), String> {
    install_with(registry, move |params| {
        Ok(Box::new(VelocityProbe {
            inner: simulation::RapierStep::new(params)?,
            object,
            samples: samples.clone(),
        }))
    })
}
struct VelocityProbe {
    inner: simulation::RapierStep,
    object: u64,
    samples: Arc<Mutex<Vec<[f32; 3]>>>,
}
impl ExecutableSystem for VelocityProbe {
    fn accesses_module_data(&self) -> bool {
        self.inner.accesses_module_data()
    }
    fn step(&mut self, ctx: &mut SystemContext<'_>, state: &mut Value) -> Result<(), String> {
        self.inner.step(ctx, state)?;
        self.samples.lock().unwrap().push(
            self.inner
                .body_linear_velocity(self.object)
                .ok_or("Missing observed body")?,
        );
        Ok(())
    }
    fn commit_tick(&mut self) -> Result<(), String> {
        self.inner.commit_tick()
    }
    fn rollback_tick(&mut self) -> Result<(), String> {
        self.inner.rollback_tick()
    }
}
