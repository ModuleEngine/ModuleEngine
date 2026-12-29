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
pub const MOTION: &str = "sample.counter.motion";
const DEFAULT_AMPLITUDE: f64 = 1.0;

/// Only the game needs the read projection. The complete authored payload
/// including any unknown fields remains in the portable component column.
#[derive(Deserialize)]
pub struct Motion {
    pub amplitude: f32,
}

fn register_motion(registry: &mut ComponentRegistry) -> Result<(), String> {
    registry.register(ComponentSchema {
        id: MOTION.into(),
        owner_module: MODULE.into(),
        version: "1".into(),
        label: "Counter motion".into(),
        defaults: serde_json::json!({"amplitude": DEFAULT_AMPLITUDE}),
        fields: vec![PropertySchema {
            id: format!("{MOTION}.amplitude"),
            label: "Amplitude".into(),
            scope: PropertyScope::Component {
                component: MOTION.into(),
            },
            value_type: PropertyType::Number { min: 0., max: 2. },
            default: Value::from(DEFAULT_AMPLITUDE),
            requires_modules: vec![],
            requires_components: vec![],
        }],
        requires_modules: vec![],
        requires_components: vec![],
    })?;
    registry.register_typed_codec::<Motion>(MOTION)
}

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
        let motion = context
            .world("world")?
            .world
            .typed_component::<Motion>(1)
            .ok_or("Counter object has no valid motion component")?;
        let x = motion.amplitude * (counter.ticks as f32 / 60.).sin();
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
            components: vec![MOTION.into()],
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
            reads: &[MOTION],
            writes: &[ECS_TRANSFORM],
        },
        |_| Ok(Box::new(Counter)),
    )?;
    registry.set_module_version(MODULE, version)?;
    register_motion(registry.components_mut())?;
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
