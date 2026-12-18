//! Scheduled Movement -> Rapier -> Collisions regressions (audit 05/06).
use module_engine_arpg::{ArpgInput, gameplay_schedule};
use module_engine_core::{
    ExecutableSystem, GameSession, SystemContext, SystemRegistry, SystemStage, WorldKind,
};
use module_engine_physics_rapier::{
    BODY, COLLIDER, install,
    verification::{
        authored, fixture, install_velocity_probe, physics_node, register, register_reject,
    },
};
use serde_json::{Value, json};
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, Ordering},
};
const ACTOR: u64 = 1;
struct ProviderWitness(bool);
impl ExecutableSystem for ProviderWitness {
    fn step(&mut self, ctx: &mut SystemContext<'_>, _: &mut Value) -> Result<(), String> {
        assert_eq!(ctx.physics_queries_available(), self.0);
        assert_eq!(ctx.is_solid_physics_obstacle(ACTOR), self.0);
        assert!(
            !ctx.is_solid_physics_obstacle(2),
            "fallback wall must not be served by provider"
        );
        Ok(())
    }
}

fn session(
    collisions: bool,
    dynamic: bool,
    speed: f32,
    start: [f32; 3],
    wall: bool,
    reject: Arc<AtomicBool>,
    velocities: Arc<Mutex<Vec<[f32; 3]>>>,
) -> GameSession {
    let mut registry = SystemRegistry::builtin();
    module_engine_arpg::install(&mut registry).unwrap();
    if dynamic {
        install_velocity_probe(&mut registry, ACTOR, velocities).unwrap();
    } else {
        install(&mut registry).unwrap();
    }
    let mut graph = gameplay_schedule();
    graph.stages.retain(|stage| {
        stage.nodes.iter().any(|node| {
            matches!(node.module.as_str(), "game.input" | "game.movement")
                || collisions && node.module == "game.collision"
        })
    });
    for stage in &mut graph.stages {
        for node in &mut stage.nodes {
            node.after.clear();
        }
    }
    if dynamic {
        let index = graph
            .stages
            .iter()
            .position(|stage| stage.nodes[0].module == "game.movement")
            .unwrap()
            + 1;
        graph.stages.insert(
            index,
            SystemStage {
                name: "Actual Rapier".into(),
                nodes: vec![physics_node()],
            },
        );
    }
    register(&mut registry, "fixture.provider_witness", move |_| {
        Ok(Box::new(ProviderWitness(dynamic)))
    });
    let witness_at = graph
        .stages
        .iter()
        .position(|stage| stage.nodes[0].module == "game.collision")
        .unwrap_or(graph.stages.len());
    graph.stages.insert(
        witness_at,
        SystemStage {
            name: "Verify actual query provider".into(),
            nodes: vec![module_engine_physics_rapier::verification::node(
                "fixture.provider_witness",
            )],
        },
    );
    graph.stages.push(SystemStage {
        name: "Late reject".into(),
        nodes: vec![register_reject(&mut registry, reject)],
    });
    let mut project = fixture(vec![]);
    project.execution = graph;
    let mut actor = authored(
        ACTOR,
        start,
        &[
            ("player", json!({})),
            (
                "actor",
                json!({"team":"player","radius":0.35,"speed":speed}),
            ),
        ],
    );
    if dynamic {
        actor.components.insert(
            BODY.into(),
            json!({"kind":"dynamic","linear_velocity":[0.,-1.,0.]}),
        );
        actor
            .components
            .insert(COLLIDER.into(), json!({"kind":"ball","radius":0.35}));
    }
    let objects = &mut project.scenes.get_mut("fixture").unwrap().objects;
    *objects = vec![actor];
    if wall {
        objects.push(authored(
            2,
            [0., 0., 0.],
            &[("obstacle", json!({"half_extents":[0.1,10.]}))],
        ));
    }
    GameSession::new_with_registry(project, WorldKind::Ecs, registry).unwrap()
}
fn position(session: &GameSession) -> [f32; 3] {
    session
        .state()
        .world
        .object(ACTOR)
        .unwrap()
        .transform
        .translation
}
#[test]
fn stabilize_motion_collisions_preserves_falling_actor_and_replays() {
    for movement in [[0., 0.], [1., 0.25]] {
        let reject = Arc::new(AtomicBool::new(false));
        let observed = Arc::new(Mutex::new(Vec::new()));
        let reference_observed = Arc::new(Mutex::new(Vec::new()));
        let mut candidate = session(
            true,
            true,
            3.,
            [0., 10., 0.],
            false,
            reject.clone(),
            observed.clone(),
        );
        let mut reference = session(
            false,
            true,
            3.,
            [0., 10., 0.],
            false,
            Arc::default(),
            reference_observed.clone(),
        );
        let input = ArpgInput {
            movement,
            ..Default::default()
        }
        .into_input();
        let mut last_y = 10.;
        for tick in 0..18 {
            reference.step(1. / 60., &input).unwrap();
            if matches!(tick, 2 | 8 | 15) {
                let before = candidate.state().clone();
                reject.store(true, Ordering::Relaxed);
                assert!(
                    candidate
                        .step(1. / 60., &input)
                        .unwrap_err()
                        .contains("fixture late physics rejection")
                );
                assert_eq!(candidate.state(), &before);
                candidate.step(0., &input).unwrap();
            } else {
                candidate.step(1. / 60., &input).unwrap();
            }
            let actual = position(&candidate);
            let expected = position(&reference);
            println!(
                "audit05 movement={movement:?} tick={tick} with={actual:?} without={expected:?} vertical_displacement={}",
                expected[1] - last_y
            );
            assert!(
                expected[1] < last_y,
                "actual Rapier must fall under gravity"
            );
            assert_eq!(
                actual[1], expected[1],
                "Collisions must preserve physics Y and subsequent vertical trajectory"
            );
            let velocity = observed.lock().unwrap().last().copied().unwrap();
            let reference_velocity = reference_observed.lock().unwrap().last().copied().unwrap();
            println!(
                "audit05 solver_velocity={velocity:?} reference_velocity={reference_velocity:?}"
            );
            assert_eq!(velocity[1], reference_velocity[1]);
            assert!(
                velocity[1] < -1.,
                "the solver must advance gravitational velocity"
            );
            last_y = expected[1];
        }
    }
}
#[test]
fn stabilize_motion_collisions_sweeps_thin_fallback_wall_and_slides() {
    for (speed, start, movement) in [
        (7680., [-64.5, 0., 0.], [1., 0.]),
        (3., [-0.46, 0., 0.], [1., 0.]),
        (30., [-0.46, 0., 0.], [1., 1.]),
    ] {
        let reject = Arc::new(AtomicBool::new(false));
        // No physics step or provider collider: exercise the authored planar fallback.
        let mut candidate = session(
            true,
            false,
            speed,
            start,
            true,
            reject.clone(),
            Arc::default(),
        );
        let input = ArpgInput {
            movement,
            ..Default::default()
        }
        .into_input();
        let before = candidate.state().clone();
        reject.store(true, Ordering::Relaxed);
        assert!(candidate.step(1. / 60., &input).is_err());
        assert_eq!(candidate.state(), &before);
        candidate.step(0., &input).unwrap();
        let actual = position(&candidate);
        println!("audit06 speed={speed} start={start:?} movement={movement:?} accepted={actual:?}");
        assert!(
            actual[0] <= -0.4499 && actual[0] >= start[0],
            "radius 0.35 must not cross wall half-width 0.1: {actual:?}"
        );
        if movement[1] != 0. {
            assert!(actual[2] > start[2], "wall permits tangential sliding");
        }
        let mut reference = session(
            true,
            false,
            speed,
            start,
            true,
            Arc::default(),
            Arc::default(),
        );
        reference.step(1. / 60., &input).unwrap();
        // Lifetime tokens identify entities within one session; independent
        // sessions intentionally allocate different tokens. Compare observable
        // accepted data here; the rejected attempt above compares the full state.
        assert_eq!(
            candidate.state().world.entities_snapshot(),
            reference.state().world.entities_snapshot()
        );
        assert_eq!(candidate.state().tick, reference.state().tick);
        assert_eq!(candidate.state().time, reference.state().time);
        assert_eq!(candidate.events(), reference.events());
    }
}
#[test]
fn stabilize_motion_collisions_retains_reverse_contact_and_rounded_corner() {
    for (start, movement, expected_x) in [
        ([64.5, 0., 0.], [-1., 0.], 0.45),
        (
            [-64.5, 0., 10.2],
            [1., 0.],
            -0.1 - (0.35_f32.powi(2) - 0.2_f32.powi(2)).sqrt(),
        ),
    ] {
        let mut actual = session(
            true,
            false,
            7680.,
            start,
            true,
            Arc::default(),
            Arc::default(),
        );
        let input = ArpgInput {
            movement,
            ..Default::default()
        }
        .into_input();
        actual.step(1. / 60., &input).unwrap();
        let p = position(&actual);
        println!("audit06 rounded contact start={start:?} accepted={p:?} expected_x={expected_x}");
        assert!(
            (p[0] - expected_x).abs() < 0.0001,
            "exact circle/box boundary: {p:?}"
        );
        assert_eq!(p[1], start[1]);
        assert_eq!(p[2], start[2]);
    }
    // Above the rounded corner there is no planar obstacle intersection.
    let mut clear = session(
        true,
        false,
        7680.,
        [-64.5, 0., 10.4],
        true,
        Arc::default(),
        Arc::default(),
    );
    clear
        .step(
            1. / 60.,
            &ArpgInput {
                movement: [1., 0.],
                ..Default::default()
            }
            .into_input(),
        )
        .unwrap();
    assert_eq!(position(&clear), [63.5, 0., 10.4]);
}
