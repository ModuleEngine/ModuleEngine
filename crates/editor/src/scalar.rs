//! Execute the scalar portion actually connected to the active world.
//! Rust preview is delegated to the Custom module, not embedded in engine core.

use module_engine_core::{GraphDocument, ModuleRegistry, ModuleRole, ScriptMode};
use module_engine_custom::CustomProgram;
use std::collections::{BTreeMap, BTreeSet};

type CompiledScalar<'a> = dyn Fn(&str, f64, f64) -> Option<Result<f64, String>> + 'a;

#[cfg(test)]
pub fn world_speed(
    document: &GraphDocument,
    source: Option<&str>,
    time: f64,
) -> Result<f32, String> {
    world_speed_compiled(
        document,
        &ModuleRegistry::builtin(),
        source,
        time,
        &|_, _, _| None,
    )
}

pub fn world_speed_compiled(
    document: &GraphDocument,
    modules: &ModuleRegistry,
    source: Option<&str>,
    time: f64,
    compiled: &CompiledScalar<'_>,
) -> Result<f32, String> {
    let value = if let Some(source) = source {
        ScalarEvaluation {
            document,
            modules,
            time,
            compiled,
            seen: BTreeSet::new(),
        }
        .evaluate(source)?
    } else {
        1.0
    };
    if !value.is_finite() || value.abs() > 100.0 {
        return Err("Speed must be a finite number within −100…100 for preview.".into());
    }
    Ok(value as f32)
}

struct ScalarEvaluation<'a> {
    document: &'a GraphDocument,
    modules: &'a ModuleRegistry,
    time: f64,
    compiled: &'a CompiledScalar<'a>,
    seen: BTreeSet<String>,
}

impl ScalarEvaluation<'_> {
    fn input(&mut self, node: &str, port: &str, default: f64) -> Result<f64, String> {
        let document = self.document;
        match document
            .root
            .edges
            .iter()
            .find(|e| e.to_node == node && e.to_port == port)
        {
            Some(edge) => self.evaluate(&edge.from_node),
            None => Ok(default),
        }
    }

    fn evaluate(&mut self, id: &str) -> Result<f64, String> {
        if !self.seen.insert(id.to_owned()) {
            return Err(format!("Scalar dependency cycle: {id}"));
        }
        let document = self.document;
        let node = document
            .root
            .nodes
            .iter()
            .find(|n| n.id == id)
            .ok_or_else(|| format!("Node {id} is missing"))?;
        let unsupported = || {
            format!(
                "Node {id}: scalar execution for module {} is not registered",
                node.module
            )
        };
        let Some(descriptor) = self.modules.descriptor(&node.module) else {
            return Err(unsupported());
        };
        let value = if descriptor.has_role(ModuleRole::ScalarValue) {
            node.params
                .get("value")
                .and_then(serde_json::Value::as_f64)
                .ok_or_else(|| format!("Node {id}: a numeric value parameter is required"))?
        } else if descriptor.has_role(ModuleRole::ClockTime) {
            self.time
        } else if descriptor.script_mode() == Some(ScriptMode::Scalar) {
            let source_id = node
                .params
                .get("source_id")
                .and_then(serde_json::Value::as_str)
                .ok_or_else(|| format!("Custom {id}: source_id is missing"))?;
            let source = document
                .custom_sources
                .get(source_id)
                .ok_or_else(|| format!("Source {source_id} is missing"))?;
            let base = self.input(id, "base", 1.0)?;
            let connected_time = self.input(id, "time", self.time)?;
            if let Some(result) = (self.compiled)(source_id, connected_time, base) {
                result?
            } else {
                CustomProgram::parse(source)
                    .map_err(|e| e.to_string())?
                    .evaluate(&BTreeMap::from([
                        ("base".into(), base),
                        ("time".into(), connected_time),
                    ]))
                    .map_err(|e| e.to_string())?
            }
        } else {
            return Err(unsupported());
        };
        self.seen.remove(id);
        if value.is_finite() {
            Ok(value)
        } else {
            Err(format!("Node {id} returned a non-finite number"))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use module_engine_core::{WorldKind, demo_document, make_edge};
    #[test]
    fn actual_wiring_controls_the_value() {
        let mut d = demo_document(WorldKind::Objects);
        d.custom_sources.insert(
            "speed".into(),
            "fn speed(time:f64,base:f64)->f64{base*3.0+time}".into(),
        );
        assert_eq!(world_speed(&d, Some("speed"), 2.0).unwrap(), 5.0);
        d.root
            .nodes
            .iter_mut()
            .find(|n| n.id == "base")
            .unwrap()
            .params["value"] = serde_json::json!(2.0);
        assert_eq!(world_speed(&d, Some("speed"), 2.0).unwrap(), 8.0);
        d.root
            .edges
            .retain(|e| e.to_node != "speed" || e.to_port != "base");
        d.root
            .edges
            .push(make_edge("clock", "value", "speed", "base"));
        assert_eq!(world_speed(&d, Some("speed"), 2.0).unwrap(), 8.0);
        assert_eq!(world_speed(&d, None, 2.0).unwrap(), 1.0);
    }
    #[test]
    fn registered_aliases_execute_through_the_preview_scalar_route() {
        let mut modules = ModuleRegistry::builtin();
        let mut document = demo_document(WorldKind::Objects);
        document.custom_sources.insert(
            "speed".into(),
            "fn speed(time:f64,base:f64)->f64{base*3.0+time}".into(),
        );
        for (id, alias) in [
            ("speed", "fixture.rust-scalar"),
            ("clock", "fixture.time"),
            ("base", "fixture.number"),
        ] {
            let node = document
                .root
                .nodes
                .iter_mut()
                .find(|node| node.id == id)
                .unwrap();
            let mut descriptor = modules.descriptor(&node.module).unwrap().clone();
            descriptor.id = alias.into();
            modules.register_module(descriptor).unwrap();
            node.module = alias.into();
            document
                .module_versions
                .insert(alias.into(), modules.module_version(alias).unwrap().into());
        }
        let runtime = module_engine_core::Runtime::from_document(&document, &modules).unwrap();
        let source = runtime.world_speed_source();
        assert_eq!(
            world_speed_compiled(
                &document,
                runtime.module_registry(),
                source.as_deref(),
                2.0,
                &|_, _, _| None
            )
            .unwrap(),
            5.0
        );
        assert_eq!(
            world_speed_compiled(
                &document,
                runtime.module_registry(),
                source.as_deref(),
                2.0,
                &|id, time, base| {
                    assert_eq!((id, time, base), ("speed", 2.0, 1.0));
                    Some(Ok(7.0))
                }
            )
            .unwrap(),
            7.0
        );
    }

    #[test]
    fn unsupported_code_stops_preview_without_losing_source() {
        let mut d = demo_document(WorldKind::Ecs);
        let source = "fn speed(time:f64,base:f64)->f64{let _x=vec![1,2];base+time}";
        d.custom_sources.insert("speed".into(), source.into());
        assert!(
            world_speed(&d, Some("speed"), 0.0)
                .unwrap_err()
                .contains("Unsupported")
        );
        assert_eq!(d.custom_sources["speed"], source);
    }
}
