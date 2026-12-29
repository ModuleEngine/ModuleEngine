//! Game-owned type, rule and static registration. The SDK knows none of these IDs.
use module_engine_core::*;
use serde::{Deserialize, Serialize};
use serde_json::Value;

pub const MODULE: &str = "sample.counter";
pub const VERSION: &str = "1.0.0";
pub const STEP: u64 = 1;
pub const SCHEMA: &str = "sample.counter/state/1";
pub const PRESENTATION: &str = "sample.counter.presentation";
pub const BOOST: &str = "sample.counter.boost";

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
        let boost = context.input_resource("input")?.pressed(BOOST);
        counter.ticks = counter
            .ticks
            .checked_add(STEP)
            .and_then(|ticks| ticks.checked_add(if boost { 60 } else { 0 }))
            .ok_or("Counter overflow")?;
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
        context
            .world_mut("world")?
            .module_data
            .insert(PRESENTATION.into(), Value::from(counter.ticks));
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
            ports: vec![
                SystemPort {
                    name: "world".into(),
                    data_type: "GameWorld".into(),
                    access,
                },
                SystemPort {
                    name: "input".into(),
                    data_type: "GameInput".into(),
                    access: ResourceAccess::Read,
                },
            ],
            requires: vec![],
        },
        EcsAccess {
            reads: &[],
            writes: &[ECS_TRANSFORM],
        },
        |_| Ok(Box::new(Counter)),
    )?;
    registry.set_module_version(MODULE, version)?;
    registry.register_game_contribution(GameContribution {
        id: PRESENTATION.into(),
        activation_modules: [MODULE.into()].into(),
        begin_tick: |_| Ok(()),
        initial_camera: |_| Camera::default(),
        follow_target: |_| None,
        decorate_snapshot: |_, _| {},
        script_input: |input| serde_json::to_value(input).expect("portable game input"),
        validate_event: |_| Ok(()),
        validate_state: |state| match state.module_data.get(PRESENTATION) {
            Some(value) if !value.is_u64() => Err("Invalid displayed counter".into()),
            _ => Ok(()),
        },
        service_requests: |_| Ok(vec![]),
        diagnostics: |state| {
            state
                .module_data
                .get(PRESENTATION)
                .cloned()
                .unwrap_or_default()
        },
    })
}
