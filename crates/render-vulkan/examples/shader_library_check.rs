//! Record cold and warm export compilation counts with isolated shader caches.
use module_engine_vulkan::{
    RenderPath, builtin_hlsl_source, builtin_manifest, default_graph, precompile_graph_at,
    shader_performance, temporal_graph,
};
use serde_json::json;
use std::{collections::BTreeMap, fs, path::PathBuf};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let out = PathBuf::from(
        std::env::args_os()
            .nth(1)
            .ok_or("Expected a new output directory")?,
    );
    fs::create_dir(&out)?;

    let forward = default_graph(RenderPath::Forward);
    let mut custom = forward.clone();
    let geometry = custom
        .nodes
        .iter_mut()
        .find(|node| node.id == "geometry")
        .unwrap();
    let source = builtin_hlsl_source(&geometry.module).unwrap();
    let mut manifest = builtin_manifest(&geometry.module).unwrap();
    manifest.vertex_entry = Some("mainVS".into());
    geometry.module = "gpu.custom".into();
    geometry.params = json!({"source_id": "explicit-vertex", "manifest": manifest});
    let sources = BTreeMap::from([("explicit-vertex".into(), source.into())]);

    let mut report = BTreeMap::new();
    for (name, graph) in [
        ("forward", forward),
        ("deferred", default_graph(RenderPath::Deferred)),
        ("temporal", temporal_graph(RenderPath::Deferred)),
        ("custom-vertex", custom),
    ] {
        let case = out.join(name);
        let root = case.join("compiler-root");
        // All inputs in this fixture are embedded or inline. An empty source
        // root keeps this case independent of checkout and global caches.
        fs::create_dir_all(&root)?;
        let before = shader_performance();
        let cold = precompile_graph_at(&graph, &sources, &root, &case.join("cold"))?;
        let first = shader_performance();
        let warm = precompile_graph_at(&graph, &sources, &root, &case.join("warm"))?;
        let second = shader_performance();
        let cold_dxc = first.dxc_invocations - before.dxc_invocations;
        let warm_dxc = second.dxc_invocations - first.dxc_invocations;
        assert!(
            cold > 0 && cold_dxc > 0 && cold == warm && warm_dxc == 0,
            "{name}"
        );
        report.insert(
            name,
            json!({
                "cold_artifacts": cold,
                "warm_artifacts": warm,
                "cold_dxc_invocations": cold_dxc,
                "warm_dxc_invocations": warm_dxc,
                "cold_cache_hits": first.spirv_cache_hits - before.spirv_cache_hits,
                "warm_cache_hits": second.spirv_cache_hits - first.spirv_cache_hits,
            }),
        );
    }
    fs::write(out.join("counts.json"), serde_json::to_vec_pretty(&report)?)?;
    Ok(())
}
