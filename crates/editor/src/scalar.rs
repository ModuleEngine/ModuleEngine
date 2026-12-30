//! Evaluate native scalar inputs connected to the preview world.
use module_engine_core::{GraphDocument, ModuleRegistry, ModuleRole};
pub fn world_speed(
    document: &GraphDocument,
    modules: &ModuleRegistry,
    source: Option<&str>,
    time: f64,
) -> Result<f32, String> {
    let value = match source {
        None => 1.0,
        Some(id) => {
            let node = document
                .root
                .nodes
                .iter()
                .find(|n| n.id == id)
                .ok_or_else(|| format!("Node {id} is missing"))?;
            let descriptor = modules
                .descriptor(&node.module)
                .ok_or_else(|| format!("Module {} is not installed", node.module))?;
            if descriptor.has_role(ModuleRole::ScalarValue) {
                node.params
                    .get("value")
                    .and_then(serde_json::Value::as_f64)
                    .ok_or_else(|| format!("Node {id}: a numeric value parameter is required"))?
            } else if descriptor.has_role(ModuleRole::ClockTime) {
                time
            } else {
                return Err(format!(
                    "Node {id}: scalar execution for module {} is not registered",
                    node.module
                ));
            }
        }
    };
    if !value.is_finite() || value.abs() > 100.0 {
        return Err("Speed must be a finite number within −100…100 for preview.".into());
    }
    Ok(value as f32)
}
#[cfg(test)]
mod tests {
    use super::*;
    use module_engine_core::{WorldKind, demo_document, make_node};
    #[test]
    fn registered_native_values_and_time_drive_preview() {
        let mut document = demo_document(WorldKind::Ecs);
        document.root.nodes.push(make_node(
            "number",
            "scalar.value",
            "Value",
            [0., 0.],
            serde_json::json!({"value":2.5}),
        ));
        document.root.nodes.push(make_node(
            "time",
            "clock.time",
            "Time",
            [0., 0.],
            serde_json::json!({}),
        ));
        let mut modules = ModuleRegistry::builtin();
        assert_eq!(
            world_speed(&document, &modules, Some("number"), 3.).unwrap(),
            2.5
        );
        assert_eq!(
            world_speed(&document, &modules, Some("time"), 3.).unwrap(),
            3.
        );
        assert_eq!(world_speed(&document, &modules, None, 3.).unwrap(), 1.);
        let mut alias = modules.descriptor("scalar.value").unwrap().clone();
        alias.id = "fixture.number".into();
        modules.register_module(alias).unwrap();
        document
            .root
            .nodes
            .iter_mut()
            .find(|n| n.id == "number")
            .unwrap()
            .module = "fixture.number".into();
        assert_eq!(
            world_speed(&document, &modules, Some("number"), 3.).unwrap(),
            2.5
        );
        document
            .root
            .nodes
            .iter_mut()
            .find(|n| n.id == "number")
            .unwrap()
            .params["value"] = serde_json::json!(101.);
        assert!(world_speed(&document, &modules, Some("number"), 3.).is_err());
        assert!(world_speed(&document, &modules, Some("missing"), 3.).is_err());
    }
}
