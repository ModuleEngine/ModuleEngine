//! Optional interaction feedback. Each instance owns only its configuration.
//! Mutable data belongs to the session so a rejected tick rolls it back.
use super::*;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Feedback {
    object: u64,
    color: [u8; 4],
    cue: String,
}

pub(super) fn install(registry: &mut SystemRegistry) -> Result<(), String> {
    let id = manifest::FEEDBACK.module;
    registry.register_with_access(
        SystemDescriptor {
            id: id.into(),
            state_schema: format!("{id}/1"),
            components: vec![],
            ports: [
                ("world", "GameWorld", ResourceAccess::ReadWrite),
                ("input", "GameInput", ResourceAccess::Read),
                ("events", "GameEvents", ResourceAccess::ReadWrite),
            ]
            .into_iter()
            .map(|(name, data_type, access)| SystemPort {
                name: name.into(),
                data_type: data_type.into(),
                access,
            })
            .collect(),
            requires: vec![],
        },
        EcsAccess {
            reads: &[],
            writes: &[ECS_OBJECT_DATA],
        },
        |params| {
            let feedback: Feedback = serde_json::from_value(params.clone())
                .map_err(|error| format!("Invalid interaction feedback parameters: {error}"))?;
            if feedback.cue.trim().is_empty() {
                return Err("Interaction feedback requires a named cue".into());
            }
            Ok(Box::new(feedback))
        },
    )
}

impl ExecutableSystem for Feedback {
    fn step(&mut self, ctx: &mut SystemContext<'_>, state: &mut Value) -> Result<(), String> {
        let ticks = state["ticks"]
            .as_u64()
            .unwrap_or_default()
            .saturating_add(1);
        let hits = ctx
            .events_resource("events")?
            .iter()
            .filter(|event| event.name == "Hit")
            .count() as u64;
        let hits = state["hits"]
            .as_u64()
            .unwrap_or_default()
            .saturating_add(hits);
        if ctx.input_resource("input")?.interact() {
            ctx.world_mut("world")?
                .apply_commands(&[WorldCommand::SetColor {
                    id: self.object,
                    color: self.color,
                }])?;
            ctx.events_resource_mut("events")?.push(
                ArpgEvent::Sound {
                    cue: self.cue.clone(),
                    object: Some(self.object),
                }
                .into(),
            );
        }
        *state = json!({"ticks": ticks, "hits": hits});
        Ok(())
    }
}
