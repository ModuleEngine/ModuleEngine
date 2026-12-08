//! Record export and render shader inventories with isolated caches.
use module_engine_core::{
    AlphaMode, Camera, EnvironmentSource, Graph, HdrPanorama, LightKind, LightShadows,
    MetallicRoughness, ObjectsWorld, RenderEnvironment, RenderOverrides, SceneLight, SceneSnapshot,
    SceneUpdate, WorldProvider, make_edge, make_node,
};
use module_engine_vulkan::{
    RenderPath, ResidentScene, SceneInput, VulkanRenderer, builtin_hlsl_source, builtin_manifest,
    default_graph, precompile_graph_at, shader_performance, temporal_graph,
};
use serde_json::json;
use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
    sync::Arc,
};

type FixtureResult<T> = Result<T, Box<dyn std::error::Error>>;

fn main() -> FixtureResult<()> {
    let mut args = std::env::args_os().skip(1);
    let out = PathBuf::from(args.next().ok_or("Expected a new output directory")?);
    let derived = match args.next().as_deref() {
        None => false,
        Some(mode) if mode == "--derived-variants" => true,
        Some(_) => return Err("Expected --derived-variants".into()),
    };
    assert!(args.next().is_none(), "Unexpected argument");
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
    let mut sources = BTreeMap::from([("explicit-vertex".into(), source.into())]);
    let mut graphs = vec![
        ("forward", forward),
        ("deferred", default_graph(RenderPath::Deferred)),
        ("temporal", temporal_graph(RenderPath::Deferred)),
        ("custom-vertex", custom),
    ];
    if derived {
        let mut with_include = graphs[3].1.clone();
        with_include
            .nodes
            .iter_mut()
            .find(|node| node.id == "geometry")
            .unwrap()
            .params["source_id"] = json!("include-vertex");
        let tinted = source.replace("o.color=v.color;", "o.color=v.color * FIXTURE_TINT;");
        assert_ne!(tinted, source);
        sources.insert(
            "include-vertex".into(),
            format!("#include \"fixture/tint.hlsli\"\n{tinted}"),
        );
        graphs.extend([
            ("custom-includes", with_include),
            ("deferred-split-inputs", split_deferred_inputs()),
            ("forward-pass-limit", forward_at_pass_limit()),
        ]);
    }

    let mut report = BTreeMap::new();
    for (name, graph) in graphs {
        let case = out.join(name);
        let root = case.join("compiler-root");
        let has_include = name == "custom-includes";
        prepare_inputs(&root, has_include)?;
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
        if derived && name != "forward-pass-limit" {
            let render_root = case.join("render-root");
            let sealed_root = case.join("cold");
            prepare_inputs(&render_root, has_include)?;
            prepare_inputs(&sealed_root, has_include)?;
            let stock_lighting = matches!(name, "forward" | "deferred" | "temporal");
            let runtime = render_inputs(
                &render_root,
                &case.join("runtime-frames"),
                &graph,
                &sources,
                stock_lighting,
            )?;
            let dxc_before_sealed = shader_performance().dxc_invocations;
            let sealed = render_inputs(
                &sealed_root,
                &case.join("sealed-frames"),
                &graph,
                &sources,
                stock_lighting,
            )?;
            assert_eq!(runtime, sealed);
            assert_eq!(shader_performance().dxc_invocations, dxc_before_sealed);
            assert!(!sealed_root.join(".work").exists());
            fs::write(
                case.join("render.json"),
                serde_json::to_vec_pretty(&runtime)?,
            )?;
        }
    }
    fs::write(out.join("counts.json"), serde_json::to_vec_pretty(&report)?)?;
    Ok(())
}

fn prepare_inputs(root: &Path, has_include: bool) -> std::io::Result<()> {
    fs::create_dir_all(root)?;
    if has_include {
        let folder = root.join("assets/gpu/fixture");
        fs::create_dir_all(&folder)?;
        fs::write(folder.join("tint.hlsli"), "#include \"color.hlsli\"\n")?;
        fs::write(
            folder.join("color.hlsli"),
            "#define FIXTURE_TINT float4(0.75, 1, 1, 1)\n",
        )?;
    }
    Ok(())
}

fn split_deferred_inputs() -> Graph {
    let mut graph = default_graph(RenderPath::Deferred);
    graph.nodes.push(make_node(
        "separate-geometry",
        "gpu.gbuffer",
        "Separate depth source",
        [0.; 2],
        json!({}),
    ));
    graph
        .edges
        .push(make_edge("scene", "value", "separate-geometry", "scene"));
    let depth = graph
        .edges
        .iter_mut()
        .find(|edge| edge.to_node == "lighting" && edge.to_port == "depth")
        .unwrap();
    depth.from_node = "separate-geometry".into();
    graph
}

fn forward_at_pass_limit() -> Graph {
    let mut graph = default_graph(RenderPath::Forward);
    let pass_count = graph.nodes.len() - 2;
    graph
        .edges
        .retain(|edge| edge.from_node != "aa" || edge.to_node != "encode");
    let mut from = "aa".to_owned();
    for index in pass_count..64 {
        let id = format!("extra-aa-{index}");
        graph.nodes.push(make_node(
            &id,
            "gpu.fxaa",
            "Chained anti-aliasing",
            [0.; 2],
            json!({}),
        ));
        graph.edges.push(make_edge(&from, "color", &id, "color"));
        from = id;
    }
    graph
        .edges
        .push(make_edge(&from, "color", "encode", "color"));
    graph
}

fn render_inputs(
    root: &Path,
    out: &Path,
    graph: &Graph,
    sources: &BTreeMap<String, String>,
    stock_lighting: bool,
) -> FixtureResult<serde_json::Value> {
    fs::create_dir(out)?;
    let mut renderer = VulkanRenderer::new_at(root.to_owned())?;
    renderer.set_detailed_stats(false);
    let mut scene = ObjectsWorld::demo().snapshot();
    let mut frames = BTreeMap::new();
    let mut render = |renderer: &mut VulkanRenderer, name: &str, input: SceneInput<'_>| {
        let frame = renderer.render_scene(
            input,
            Camera::default(),
            96,
            72,
            graph,
            sources,
            &RenderOverrides::default(),
        )?;
        assert_eq!(frame.rgba.len(), 96 * 72 * 4);
        fs::write(out.join(format!("{name}.rgba")), frame.rgba)?;
        let work = renderer.last_frame_work().unwrap();
        frames.insert(
            name.to_owned(),
            json!({
                "clustered_points": work.clustered_local_lights,
                "shadow_views": work.shadow_views,
                "environment": work.environment_lighting,
                "resident": work.resident_scene,
                "culling": work.culling_mode,
            }),
        );
        Ok::<_, Box<dyn std::error::Error>>(work)
    };
    render(&mut renderer, "base", SceneInput::Snapshot(&scene))?;
    if stock_lighting {
        if renderer.capabilities().gpu_frustum_culling {
            let mut retained = ResidentScene::default();
            retained.apply(SceneUpdate::Reset {
                revision: 0,
                snapshot: scene.clone(),
            })?;
            let work = render(
                &mut renderer,
                "retained",
                SceneInput::Retained(&mut retained),
            )?;
            assert!(work.resident_scene);
            // Temporal jitter is supported on resident geometry while Hi-Z
            // culling needs integer-aligned samples.
            let temporal = graph.nodes.iter().any(|node| node.module == "gpu.taa");
            assert_eq!(work.culling_mode.is_some(), !temporal);
        }
        add_lighting_inputs(&mut scene);
        let work = render(
            &mut renderer,
            "clustered-blend",
            SceneInput::Snapshot(&scene),
        )?;
        assert_eq!(work.clustered_local_lights, 1);
        scene.lights[0].shadows = Some(LightShadows { cache_static: true });
        let work = render(&mut renderer, "shadows", SceneInput::Snapshot(&scene))?;
        assert_eq!(work.shadow_views, 6);
        scene.environment = Some(RenderEnvironment {
            source: EnvironmentSource::Panorama(Arc::new(HdrPanorama {
                width: 2,
                height: 1,
                pixels: vec![[0.2, 0.35, 0.7], [0.3, 0.4, 0.5]],
            })),
            intensity: 1.,
            rotation_degrees: 0.,
        });
        let work = render(
            &mut renderer,
            "environment-shadows",
            SceneInput::Snapshot(&scene),
        )?;
        assert!(work.environment_lighting && work.shadow_views == 6);
        scene.lights[0].shadows = None;
        let work = render(&mut renderer, "environment", SceneInput::Snapshot(&scene))?;
        assert!(work.environment_lighting && work.shadow_views == 0);
    }
    Ok(json!({"adapter": renderer.device_name(), "frames": frames}))
}

fn add_lighting_inputs(scene: &mut SceneSnapshot) {
    scene.items[0].material.pbr = Some(MetallicRoughness {
        alpha_mode: AlphaMode::Mask,
        double_sided: true,
        ..Default::default()
    });
    scene.items[1].material.pbr = Some(MetallicRoughness {
        alpha_mode: AlphaMode::Blend,
        double_sided: true,
        ..Default::default()
    });
    scene.items[1].material.base_color[3] = 0.6;
    scene.lights = vec![SceneLight {
        id: 10001,
        kind: LightKind::Point,
        position: [0., 2., 0.],
        direction: [0., -1., 0.],
        color: [0.02, 1., 0.02],
        intensity: 20.,
        range: 6.,
        inner_angle_cos: 1.,
        outer_angle_cos: 0.,
        shadows: None,
    }];
}
