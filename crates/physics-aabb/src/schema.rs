use crate::{BOX_BODY, MODULE_ID};
use module_engine_core::{
    ComponentRegistry, ComponentSchema, PropertySchema, PropertyScope, PropertyType, WorldObject,
};
use serde::{Deserialize, Serialize};

pub(crate) const MAX_SIZE: f32 = 10_000.0;
pub(crate) const MIN_SIZE: f32 = 0.001;
pub(crate) const MAX_POSITION: f32 = 10_000.0;

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum BodyKind {
    #[default]
    Fixed,
    Dynamic,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct BoxBody {
    pub kind: BodyKind,
    pub half_extents: [f32; 3],
    pub linear_velocity: [f32; 3],
    pub sensor: bool,
}

impl Default for BoxBody {
    fn default() -> Self {
        Self {
            kind: BodyKind::Fixed,
            half_extents: [0.5; 3],
            linear_velocity: [0.; 3],
            sensor: false,
        }
    }
}

impl BoxBody {
    pub fn validate(self, object: &WorldObject) -> Result<(), String> {
        let id = object.id;
        if object.parent.is_some() || object.transform.rotation != [0.; 3] {
            return Err(format!(
                "Axis-aligned physics box {id} must be an unrotated scene root"
            ));
        }
        if !bounded(object.transform.translation, MAX_POSITION)
            || !valid_size(self.half_extents)
            || !bounded(self.linear_velocity, MAX_SIZE)
        {
            return Err(format!("Axis-aligned physics box {id} is out of range"));
        }
        if self.kind == BodyKind::Fixed && self.linear_velocity != [0.; 3] {
            return Err(format!(
                "Fixed axis-aligned physics box {id} has initial velocity"
            ));
        }
        Ok(())
    }
}

pub(crate) fn bounded(values: [f32; 3], limit: f32) -> bool {
    values.iter().all(|value| value.abs() <= limit)
}

pub(crate) fn valid_size(values: [f32; 3]) -> bool {
    values
        .iter()
        .all(|value| (MIN_SIZE..=MAX_SIZE).contains(value))
}

pub(crate) fn install(registry: &mut ComponentRegistry) -> Result<(), String> {
    let defaults = serde_json::to_value(BoxBody::default()).map_err(|error| error.to_string())?;
    let field = |key: &str, label: &str, value_type| PropertySchema {
        id: format!("{BOX_BODY}.{key}"),
        label: label.into(),
        scope: PropertyScope::Component {
            component: BOX_BODY.into(),
        },
        value_type,
        default: defaults
            .pointer(&format!("/{}", key.replace('.', "/")))
            .unwrap()
            .clone(),
        requires_modules: vec![],
        requires_components: vec![],
    };
    let mut fields = vec![
        field(
            "kind",
            "Body type",
            PropertyType::Enum {
                choices: vec!["fixed".into(), "dynamic".into()],
            },
        ),
        field("sensor", "Sensor", PropertyType::Boolean),
    ];
    for (key, label, min) in [
        ("half_extents", "Half extent", 0.001),
        ("linear_velocity", "Initial velocity", -f64::from(MAX_SIZE)),
    ] {
        for (index, axis) in ["X", "Y", "Z"].into_iter().enumerate() {
            fields.push(field(
                &format!("{key}.{index}"),
                &format!("{label} {axis}"),
                PropertyType::Number {
                    min,
                    max: f64::from(MAX_SIZE),
                },
            ));
        }
    }
    registry.register_with_validator(
        ComponentSchema {
            id: BOX_BODY.into(),
            owner_module: MODULE_ID.into(),
            version: "1".into(),
            label: "Axis-aligned physics box".into(),
            defaults,
            fields,
            requires_modules: vec![],
            requires_components: vec![],
        },
        |entity, _| {
            BoxBody::deserialize(&entity.components[BOX_BODY])
                .map_err(|error| format!("Axis-aligned physics box {}: {error}", entity.object.id))?
                .validate(&entity.object)
        },
    )?;
    registry.register_typed_codec::<BoxBody>(BOX_BODY)
}
