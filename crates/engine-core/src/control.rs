//! Owned, portable command packets shared by world implementations and native
//! game systems. Commands use stable object/pass/resource IDs, not Rust pointers.

use crate::{ComponentRegistry, Transform};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};

/// Editable local object state. Parent IDs define the same hierarchy in both
/// built-in stores; transforms are local to that parent, never renderer matrices.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct WorldObject {
    /// A nonzero stable object ID.
    pub id: u64,
    pub parent: Option<u64>,
    pub transform: Transform,
    pub color: [u8; 4],
}

/// Supported world mutations. Remove deletes the whole descendant subtree.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum WorldCommand {
    SetPosition { id: u64, position: [f32; 3] },
    Translate { id: u64, delta: [f32; 3] },
    SetTransform { id: u64, transform: Transform },
    SetColor { id: u64, color: [u8; 4] },
    Spawn { object: WorldObject },
    Remove { id: u64 },
}

/// Explicit named-resource operations, in submission order. The renderer must
/// reject unknown resources and incompatible copy/clear operations.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum RenderResourceCommand {
    ClearResource { name: String, value: [f32; 4] },
    CopyResource { from: String, to: String },
}

/// Portable render controls. Parameter compatibility is validated by the renderer
/// owning the selected pass contract; core never silently invents a GPU operation.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum RenderCommand {
    SetParameter {
        pass: String,
        name: String,
        value: Value,
    },
    SetEnabled {
        pass: String,
        enabled: bool,
    },
    ClearResource {
        name: String,
        value: [f32; 4],
    },
    CopyResource {
        from: String,
        to: String,
    },
}

/// One serialized command; batches can be validated before mutating the world.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum ControlCommand {
    World(WorldCommand),
    Render(RenderCommand),
}

/// Persistent pass overrides and one-frame named resource operations.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct RenderOverrides {
    pub parameters: BTreeMap<String, BTreeMap<String, Value>>,
    pub enabled: BTreeMap<String, bool>,
    pub resource_commands: Vec<RenderResourceCommand>,
}

impl RenderOverrides {
    /// Clear previous one-frame operations while retaining parameters/enabled.
    pub fn begin_frame(&mut self) {
        self.resource_commands.clear();
    }

    /// Validate and stage a complete batch; errors leave these overrides intact.
    /// Resource existence and pass-specific ranges belong to the GPU executor.
    pub fn apply_commands(&mut self, commands: &[RenderCommand]) -> Result<(), String> {
        if commands.len() > 4096 {
            return Err("Render command batch exceeds 4096 operations".into());
        }
        let mut candidate = self.clone();
        for command in commands {
            match command {
                RenderCommand::SetParameter { pass, name, value } => {
                    validate_name(pass)?;
                    validate_name(name)?;
                    if !value.as_f64().is_some_and(f64::is_finite) {
                        return Err("Render parameters must be finite numeric scalars".into());
                    }
                    if serde_json::to_vec(value).map_err(|e| e.to_string())?.len() > 65536 {
                        return Err("Render parameter exceeds 64 KiB".into());
                    }
                    candidate
                        .parameters
                        .entry(pass.clone())
                        .or_default()
                        .insert(name.clone(), value.clone());
                }
                RenderCommand::SetEnabled { pass, enabled } => {
                    validate_name(pass)?;
                    candidate.enabled.insert(pass.clone(), *enabled);
                }
                RenderCommand::ClearResource { name, value } => {
                    validate_name(name)?;
                    if !value.iter().all(|v| v.is_finite()) {
                        return Err("Clear values must be finite".into());
                    }
                    candidate
                        .resource_commands
                        .push(RenderResourceCommand::ClearResource {
                            name: name.clone(),
                            value: *value,
                        });
                }
                RenderCommand::CopyResource { from, to } => {
                    validate_name(from)?;
                    validate_name(to)?;
                    if from == to {
                        return Err("Resource copy needs distinct source and destination".into());
                    }
                    candidate
                        .resource_commands
                        .push(RenderResourceCommand::CopyResource {
                            from: from.clone(),
                            to: to.clone(),
                        });
                }
            }
        }
        if candidate.resource_commands.len() > 4096 {
            return Err("Pending resource operations exceed 4096".into());
        }
        *self = candidate;
        Ok(())
    }
}

fn validate_name(name: &str) -> Result<(), String> {
    if name.trim().is_empty() || name.len() > 256 {
        Err("Pass/parameter/resource names need 1..256 bytes".into())
    } else {
        Ok(())
    }
}

impl WorldCommand {
    pub(crate) fn value_target(&self) -> Option<u64> {
        match *self {
            Self::SetPosition { id, .. }
            | Self::Translate { id, .. }
            | Self::SetTransform { id, .. }
            | Self::SetColor { id, .. } => Some(id),
            Self::Spawn { .. } | Self::Remove { .. } => None,
        }
    }
}

pub(crate) fn check_world_packet_size(commands: &[WorldCommand]) -> Result<(), String> {
    if commands.len() > 4096 {
        return Err("World command batch exceeds 4096 operations".into());
    }
    Ok(())
}

/// Common transactional semantics, using an owned DTO map as scratch space.
pub(crate) fn edit_object_map(
    candidate: &mut BTreeMap<u64, WorldObject>,
    commands: &[WorldCommand],
) -> Result<(), String> {
    const NONZERO_ID_REQUIRED: &str = "Entity IDs must be nonzero";
    check_world_packet_size(commands)?;
    if candidate.contains_key(&0) {
        return Err(NONZERO_ID_REQUIRED.into());
    }
    for command in commands {
        match command {
            WorldCommand::Spawn { object } => {
                if object.id == 0 {
                    return Err(NONZERO_ID_REQUIRED.into());
                }
                if candidate.contains_key(&object.id) {
                    return Err(format!("Object {} already exists", object.id));
                }
                candidate.insert(object.id, object.clone());
            }
            WorldCommand::Remove { id } => {
                if !candidate.contains_key(id) {
                    return Err(format!("Object {id} does not exist"));
                }
                let mut removed = BTreeSet::from([*id]);
                loop {
                    let children: Vec<_> = candidate
                        .values()
                        .filter(|o| {
                            o.parent.is_some_and(|p| removed.contains(&p))
                                && !removed.contains(&o.id)
                        })
                        .map(|o| o.id)
                        .collect();
                    if children.is_empty() {
                        break;
                    }
                    removed.extend(children);
                }
                candidate.retain(|id, _| !removed.contains(id));
            }
            command => {
                edit_object_values(command, candidate.get_mut(&command.value_target().unwrap()))?
            }
        }
    }
    validate_object_map(candidate)
}

pub(crate) fn edit_object_values(
    command: &WorldCommand,
    object: Option<&mut WorldObject>,
) -> Result<(), String> {
    let target = || {
        object.ok_or_else(|| format!("Object {} does not exist", command.value_target().unwrap()))
    };
    match command {
        WorldCommand::SetPosition { position, .. } => {
            if !position.iter().all(|v| v.is_finite()) {
                return Err("Position must be finite".into());
            }
            target()?.transform.translation = *position;
        }
        WorldCommand::Translate { delta, .. } => {
            if !delta.iter().all(|v| v.is_finite()) {
                return Err("Translation delta must be finite".into());
            }
            for (value, delta) in target()?.transform.translation.iter_mut().zip(delta) {
                *value += delta;
            }
        }
        WorldCommand::SetTransform { transform, .. } => {
            if !ComponentRegistry::TRANSFORM.is_finite(transform) {
                return Err("Transform must be finite".into());
            }
            target()?.transform = *transform;
        }
        WorldCommand::SetColor { color, .. } => target()?.color = *color,
        WorldCommand::Spawn { .. } | WorldCommand::Remove { .. } => {
            unreachable!("Structural commands use the object map")
        }
    }
    Ok(())
}

pub(crate) fn validate_object_transform(id: u64, transform: &Transform) -> Result<(), String> {
    if !ComponentRegistry::TRANSFORM.is_finite(transform) {
        return Err(format!("Object {id} has a nonfinite transform"));
    }
    Ok(())
}

fn validate_object_map(candidate: &BTreeMap<u64, WorldObject>) -> Result<(), String> {
    if candidate.len() > 65536 {
        return Err("Built-in editable world exceeds 65536 objects".into());
    }
    for object in candidate.values() {
        validate_object_transform(object.id, &object.transform)?;
        let mut visited = BTreeSet::from([object.id]);
        let mut parent = object.parent;
        while let Some(id) = parent {
            if !visited.insert(id) {
                return Err(format!("Object {} creates a parent cycle", object.id));
            }
            if visited.len() > 128 {
                return Err("Built-in editable hierarchy exceeds depth 128".into());
            }
            parent = candidate
                .get(&id)
                .ok_or_else(|| format!("Parent {id} does not exist"))?
                .parent;
        }
    }
    Ok(())
}

/// Dry-run portable world validation. Hosts can stage renderer controls first,
/// then validate this batch before applying any part of a native command batch.
pub fn validate_world_commands(
    objects: &[WorldObject],
    commands: &[WorldCommand],
) -> Result<(), String> {
    let mut map: BTreeMap<_, _> = objects.iter().cloned().map(|o| (o.id, o)).collect();
    if map.len() != objects.len() {
        return Err("Object packet has duplicate IDs".into());
    }
    edit_object_map(&mut map, commands)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn render_override_batch_is_transactional_and_resource_operations_are_ordered() {
        let mut overrides = RenderOverrides::default();
        overrides
            .apply_commands(&[RenderCommand::SetParameter {
                pass: "tone".into(),
                name: "exposure".into(),
                value: Value::from(2.0),
            }])
            .unwrap();
        let before = overrides.clone();
        assert!(
            overrides
                .apply_commands(&[
                    RenderCommand::SetEnabled {
                        pass: "ssao".into(),
                        enabled: false
                    },
                    RenderCommand::CopyResource {
                        from: "same".into(),
                        to: "same".into()
                    }
                ])
                .is_err()
        );
        assert_eq!(before, overrides);
        overrides
            .apply_commands(&[
                RenderCommand::ClearResource {
                    name: "a.color".into(),
                    value: [0.; 4],
                },
                RenderCommand::CopyResource {
                    from: "a.color".into(),
                    to: "b.color".into(),
                },
            ])
            .unwrap();
        assert_eq!(overrides.resource_commands.len(), 2);
        overrides.begin_frame();
        assert!(overrides.resource_commands.is_empty());
        assert_eq!(overrides.parameters["tone"]["exposure"], 2.0);
    }
}
