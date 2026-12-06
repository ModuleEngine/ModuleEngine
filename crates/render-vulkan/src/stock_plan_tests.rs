use super::*;
use std::hash::{DefaultHasher, Hash, Hasher};

fn source_hash(source: &str) -> u64 {
    let mut hash = DefaultHasher::new();
    source.hash(&mut hash);
    hash.finish()
}

fn plan_snapshot(plan: &Plan) -> serde_json::Value {
    let passes: Vec<_> = plan
        .passes
        .iter()
        .map(|pass| {
            json!({
                "id": pass.id, "module": pass.module, "manifest": pass.manifest,
                "inputs": pass.inputs, "params": pass.params,
                "source_hash": source_hash(&pass.source), "dependency_hash": pass.dependency_hash,
                "clustered_lights": pass.clustered_lights, "shadow_atlas": pass.shadow_atlas,
                "environment": pass.environment, "reactive_alpha": pass.reactive_alpha,
            })
        })
        .collect();
    json!({"output": plan.output, "passes": passes})
}

// Use the same stock geometry and display chain with all optional HDR passes
// present, plus the independently rendered normals/depth inputs for SSAO.
fn extended_graph(path: RenderPath) -> Graph {
    let mut graph = default_graph(path);
    graph.nodes.push(make_node(
        "depth",
        "gpu.depth_normal",
        "Depth and normals",
        [440., 210.],
        json!({}),
    ));
    graph.edges.retain(|edge| {
        !matches!(
            (edge.from_node.as_str(), edge.to_node.as_str()),
            ("geometry", "ao") | ("ao", "tonemap")
        )
    });
    graph.edges.extend([
        make_edge("scene", "value", "depth", "scene"),
        make_edge("depth", "normals", "ao", "normals"),
        make_edge("depth", "depth", "ao", "depth"),
        make_edge("ao", "color", "bloom", "color"),
        make_edge("bloom", "color", "auto_exposure", "color"),
        make_edge("auto_exposure", "color", "tonemap", "color"),
    ]);
    if path == RenderPath::Forward {
        graph
            .edges
            .push(make_edge("geometry", "color", "ao", "color"));
    }
    for (id, module) in [("bloom", BLOOM), ("auto_exposure", AUTO_EXPOSURE)] {
        graph
            .nodes
            .push(make_node(id, module, id, [810., 90.], json!({})));
    }
    let tonemap = graph
        .nodes
        .iter_mut()
        .find(|node| node.id == "tonemap")
        .unwrap();
    tonemap.module = CAMERA_TONEMAP.into();
    tonemap.params = json!({});
    graph
}

#[test]
fn stock_passes_prepare_default_temporal_and_extended_plans() {
    let mut entries = BTreeMap::new();
    for descriptor in module_descriptors() {
        let Some(manifest) = builtin_manifest(&descriptor.id) else {
            assert_eq!(descriptor.id, "gpu.custom");
            continue;
        };
        validate_manifest(&manifest).unwrap();
        let scalars: BTreeMap<_, _> = manifest
            .parameters
            .iter()
            .filter_map(|name| {
                builtin_scalar(&descriptor.id, name).map(|scalar| {
                    assert!(scalar.accepts(scalar.default));
                    // Compare scalar values exactly, including fractional limits.
                    (
                        name,
                        json!([
                            scalar.default.to_bits(),
                            scalar.min.to_bits(),
                            scalar.max.to_bits(),
                            scalar.integer
                        ]),
                    )
                })
            })
            .collect();
        let editable = builtin_hlsl_source(&descriptor.id).map(source_hash);
        entries.insert(descriptor.id.clone(), json!({
            "descriptor": descriptor, "manifest": manifest, "scalars": scalars, "editable": editable,
        }));
    }
    assert_eq!(entries.len(), 12);
    assert!(builtin_manifest("gpu.internal_blend").is_none());
    assert!(builtin_manifest("gpu.internal_sky").is_none());

    let root = crate::compiler::resource_root();
    let mut plans = BTreeMap::new();
    let mut planned_modules = BTreeSet::new();
    for path in [RenderPath::Forward, RenderPath::Deferred] {
        for (kind, graph) in [
            ("default", default_graph(path)),
            ("temporal", temporal_graph(path)),
            ("extended", extended_graph(path)),
        ] {
            let base = build_plan_at(&graph, &BTreeMap::new(), &root).unwrap();
            planned_modules.extend(base.passes.iter().map(|pass| pass.module.clone()));
            let mut effective = base.with_surface_payload().unwrap_or_else(|| base.clone());
            effective = effective.with_transparency(&root).unwrap();
            effective = effective.with_environment(&root).unwrap();
            assert!(effective.passes.iter().any(Pass::transparency));
            assert!(effective.passes.iter().any(Pass::sky));
            assert!(effective.enable_clustered_lights(true));
            plans.insert(
                format!("{path:?}/{kind}"),
                json!({
                    "base": plan_snapshot(&base), "effective": plan_snapshot(&effective),
                }),
            );
        }
    }
    assert_eq!(planned_modules, entries.keys().cloned().collect());

    if let Some(path) = std::env::var_os("MODULE_ENGINE_TEST_STOCK_PLAN_OUTPUT") {
        std::fs::write(
            path,
            serde_json::to_vec_pretty(&json!({"catalog": entries, "plans": plans})).unwrap(),
        )
        .unwrap();
    }
}
