//! Real scheduled damage and publication rollback: preserve authored health payloads.
use super::*;
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, Ordering},
};

struct ObserveHealth {
    observed: Arc<Mutex<Vec<Value>>>,
    reject: Arc<AtomicBool>,
}
impl ExecutableSystem for ObserveHealth {
    fn step(&mut self, ctx: &mut SystemContext<'_>, state: &mut Value) -> Result<(), String> {
        let health = ctx.game.world.component(2, "health").unwrap().clone();
        self.observed.lock().unwrap().push(health.clone());
        *state = health;
        Ok(())
    }
    fn commit_tick(&mut self) -> Result<(), String> {
        if self.reject.load(Ordering::SeqCst) {
            Err("fixture late health rejection".into())
        } else {
            Ok(())
        }
    }
}

fn encounter(health: Value) -> GameProject {
    let mut project = demo_project();
    let mut attacker = project.scenes["arena"].objects[0].clone();
    attacker.object.transform.translation = [0.; 3];
    attacker.components.insert(
        "melee".into(),
        json!({"range":2.,"damage":1.,"cooldown":1.,"arc":std::f32::consts::TAU,"duration":1.,"windup":0.}),
    );
    let mut target = attacker.clone();
    target.object.id = 2;
    target.object.transform.translation = [0., 0., 1.];
    target.components = BTreeMap::from([
        (
            "actor".into(),
            json!({"team":"enemy","radius":0.35,"speed":0.}),
        ),
        ("health".into(), health),
    ]);
    project.scenes.get_mut("arena").unwrap().objects = vec![attacker, target];
    project.prefabs.clear();
    project.audio_cues.clear();
    project.execution.stages.retain_mut(|stage| {
        stage.nodes.retain_mut(|node| {
            node.after.clear();
            ["game.input", "game.combat", "game.health"].contains(&node.module.as_str())
        });
        !stage.nodes.is_empty()
    });
    project.execution.stages.push(SystemStage {
        name: "Observe after health".into(),
        nodes: vec![SystemNode {
            id: "fixture.observe-health".into(),
            module: "fixture.observe-health".into(),
            params: Value::Null,
            bindings: BTreeMap::new(),
            after: vec![],
        }],
    });
    project
}

#[test]
fn combat_damage_preserves_authored_health_and_late_rejection() {
    for kind in [WorldKind::Objects, WorldKind::Ecs] {
        for maximum in [json!(10), json!(10.0), json!(10.000000000000002)] {
            let original = json!({"maximum":maximum,"current":10,"shield":{"charges":3,"nested":{"Exact-Key":null,"numbers":[1,1.0,-0.0]}},"future":null});
            let mut expected = original.clone();
            expected["current"] = json!(9.0);
            let reject = Arc::new(AtomicBool::new(true));
            let observed = Arc::new(Mutex::new(Vec::new()));
            let mut registry = registry();
            let (factory_reject, factory_observed) = (reject.clone(), observed.clone());
            registry
                .register(
                    SystemDescriptor {
                        id: "fixture.observe-health".into(),
                        state_schema: "1".into(),
                        components: vec![],
                        ports: vec![],
                        requires: vec![],
                    },
                    move |_| {
                        Ok(Box::new(ObserveHealth {
                            observed: factory_observed.clone(),
                            reject: factory_reject.clone(),
                        }))
                    },
                )
                .unwrap();
            let mut session =
                GameSession::new_with_registry(encounter(original.clone()), kind, registry)
                    .unwrap();
            let before = session.state().clone();
            let states = session.system_states();
            let snapshot = session.snapshot();
            let events = session.events().to_vec();
            let input = ArpgInput {
                attack: true,
                aim_world: [0., 0., 1.],
                ..Default::default()
            }
            .into_input();
            assert!(
                session
                    .step(1. / 60., &input)
                    .unwrap_err()
                    .contains("fixture late health rejection")
            );
            assert_eq!(
                session.state(),
                &before,
                "rejected world/frame/time must roll back"
            );
            assert_eq!(session.system_states(), states);
            assert_eq!(session.events(), events);
            assert_eq!(session.snapshot(), snapshot);
            let seen = observed.lock().unwrap()[0].clone();
            println!(
                "kind={kind:?} maximum={} downstream={seen}",
                original["maximum"]
            );
            assert_eq!(
                serde_json::to_vec(&seen).unwrap(),
                serde_json::to_vec(&expected).unwrap(),
                "the next scheduled system must see only current changed"
            );
            reject.store(false, Ordering::SeqCst);
            assert_eq!(session.step_budget(0., &input, 1).unwrap(), 1);
            assert_eq!(observed.lock().unwrap().len(), 2);
            assert_eq!(observed.lock().unwrap()[1], expected);
            assert_eq!(
                session.state().world.component(2, "health"),
                Some(&expected)
            );
            assert_eq!(session.events().iter().filter_map(|event| ArpgEvent::try_from(event).ok()).filter(|event| matches!(event, ArpgEvent::Hit { attacker:1,target:2,damage } if *damage == 1.)).count(), 1);
        }
    }
}

#[test]
fn combat_damage_preserves_accepted_tick_when_staged_health_is_an_array() {
    struct StageArray;
    impl ExecutableSystem for StageArray {
        fn step(&mut self, ctx: &mut SystemContext<'_>, state: &mut Value) -> Result<(), String> {
            *ctx.game.world.component_mut(2, "health").unwrap() = json!([10, 10]);
            *state = json!({"attempted":true});
            Ok(())
        }
    }
    for kind in [WorldKind::Objects, WorldKind::Ecs] {
        let mut project = encounter(json!({"maximum":10,"current":10,"shield":{"charges":3}}));
        let combat = project
            .execution
            .stages
            .iter()
            .position(|stage| stage.nodes.iter().any(|node| node.module == "game.combat"))
            .unwrap();
        project.execution.stages.insert(
            combat,
            SystemStage {
                name: "Stage malformed health".into(),
                nodes: vec![SystemNode {
                    id: "fixture.stage-array".into(),
                    module: "fixture.stage-array".into(),
                    params: Value::Null,
                    bindings: BTreeMap::new(),
                    after: vec![],
                }],
            },
        );
        // The observer is not needed: Combat must return an error before reaching it.
        project.execution.stages.pop();
        let mut registry = registry();
        registry
            .register(
                SystemDescriptor {
                    id: "fixture.stage-array".into(),
                    state_schema: "1".into(),
                    components: vec![],
                    ports: vec![],
                    requires: vec![],
                },
                |_| Ok(Box::new(StageArray)),
            )
            .unwrap();
        let mut session = GameSession::new_with_registry(project, kind, registry).unwrap();
        let before = session.state().clone();
        let states = session.system_states();
        let events = session.events().to_vec();
        let snapshot = session.snapshot();
        let input = ArpgInput {
            attack: true,
            aim_world: [0., 0., 1.],
            ..Default::default()
        }
        .into_input();
        let error = session.step(1. / 60., &input).unwrap_err();
        assert!(
            error.contains("Object 2 health must be an object"),
            "{error}"
        );
        assert_eq!(session.state(), &before);
        assert_eq!(session.system_states(), states);
        assert_eq!(session.events(), events);
        assert_eq!(session.snapshot(), snapshot);
    }
}
