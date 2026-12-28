//! Game-owned type, rule and static registration. The SDK knows none of these IDs.
use module_engine_core::*;
use serde::{Deserialize, Serialize};
use serde_json::Value;

pub const MODULE: &str = "sample.counter";
pub const VERSION: &str = "1.0.0";
pub const STEP: u64 = 1;
pub const SCHEMA: &str = "sample.counter/state/1";

#[derive(Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CounterState {
    pub ticks: u64,
}

struct Counter;
impl ExecutableSystem for Counter {
    fn step(&mut self, context: &mut SystemContext<'_>, state: &mut Value) -> Result<(), String> {
        let mut counter: CounterState = if state.is_null() {
            CounterState::default()
        } else {
            serde_json::from_value(state.clone()).map_err(|e| e.to_string())?
        };
        counter.ticks = counter.ticks.checked_add(STEP).ok_or("Counter overflow")?;
        // The game owns this rule; the same system runs headless and in Player.
        // A periodic motion makes the external system visible in the window.
        let x = (counter.ticks as f32 / 60.).sin();
        context
            .world_mut("world")?
            .apply_commands(&[WorldCommand::SetTransform {
                id: 1,
                transform: Transform {
                    translation: [x, 0., 0.],
                    ..Default::default()
                },
            }])?;
        *state = serde_json::to_value(counter).map_err(|e| e.to_string())?;
        Ok(())
    }
}

pub fn install(registry: &mut SystemRegistry) -> Result<(), String> {
    install_contract(registry, VERSION, SCHEMA, ResourceAccess::ReadWrite)
}

pub fn install_contract(
    registry: &mut SystemRegistry,
    version: &str,
    schema: &str,
    access: ResourceAccess,
) -> Result<(), String> {
    registry.register_with_access(
        SystemDescriptor {
            id: MODULE.into(),
            state_schema: schema.into(),
            components: vec![],
            ports: vec![SystemPort {
                name: "world".into(),
                data_type: "GameWorld".into(),
                access,
            }],
            requires: vec![],
        },
        EcsAccess {
            reads: &[],
            writes: &[ECS_TRANSFORM],
        },
        |_| Ok(Box::new(Counter)),
    )?;
    registry.set_module_version(MODULE, version)
}
