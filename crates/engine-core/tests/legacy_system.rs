//! Standalone consumer of the original native system registration API.
use module_engine_core::*;
use serde_json::{Value, json};
use std::collections::BTreeMap;

struct LegacyCounter;

impl ExecutableSystem for LegacyCounter {
    fn step(&mut self, context: &mut SystemContext<'_>, _: &mut Value) -> Result<(), String> {
        let next = context.resource("value")?.as_u64().unwrap() + 1;
        context.set_resource("value", json!(next))
    }
}

fn install(registry: &mut SystemRegistry) -> Result<(), String> {
    registry.register(
        SystemDescriptor {
            id: "legacy.counter".into(),
            state_schema: "legacy.counter/1".into(),
            components: vec![],
            ports: vec![SystemPort {
                name: "value".into(),
                data_type: "Unsigned".into(),
                access: ResourceAccess::ReadWrite,
            }],
            requires: vec![],
        },
        |_| Ok(Box::new(LegacyCounter)),
    )
}

fn run(registry: &SystemRegistry) -> SystemExecutor {
    let graph = ExecutionGraph {
        resources: vec![SystemResource {
            name: "counter".into(),
            data_type: "Unsigned".into(),
            external: true,
            initial: json!(0),
        }],
        stages: vec![SystemStage {
            name: "old-stage".into(),
            nodes: vec![SystemNode {
                id: "legacy-instance".into(),
                module: "legacy.counter".into(),
                params: Value::Null,
                bindings: BTreeMap::from([("value".into(), "counter".into())]),
                after: vec![],
            }],
        }],
    };
    let mut executor = SystemExecutor::new(&graph, registry).unwrap();
    let mut game = GameState {
        scene: "legacy".into(),
        time: 0.,
        tick: 0,
        world: EcsWorld::from_objects(vec![]).unwrap(),
        module_data: Default::default(),
        control: Default::default(),
    };
    for _ in 0..3 {
        executor
            .step(&mut game, &GameInput::default(), 1. / 60., &mut vec![])
            .unwrap();
    }
    assert_eq!(executor.resources()["counter"].value, json!(3));
    executor
}

#[test]
fn the_original_descriptor_literal_and_registration_run_three_ticks() {
    let mut registry = SystemRegistry::default();
    install(&mut registry).unwrap();
    run(&registry);
}

#[cfg(feature = "system-access-checks")]
#[test]
fn verification_warns_once_for_the_same_external_module() {
    let mut registry = SystemRegistry::default();
    registry.enable_system_access_checks();
    install(&mut registry).unwrap();
    assert_eq!(registry.ecs_access("legacy.counter"), None);
    let executor = run(&registry);
    let warnings = executor.system_access_warnings();
    assert_eq!(warnings.len(), 1);
    assert!(warnings[0].contains("legacy-instance"));
}
