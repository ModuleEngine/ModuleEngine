//! Compare authored lighting choices and old and new sealed shader packages.
use module_engine_core::{
    AlphaMode, Camera, Graph, LightKind, LightShadows, Material, Mesh, MetallicRoughness,
    RenderItem, RenderOverrides, SceneLight, SceneSnapshot, identity_matrix,
};
use module_engine_vulkan::{
    RenderPath, VulkanRenderer, default_graph, precompile_graph_at, shader_performance,
};
use serde_json::json;
use std::{collections::BTreeMap, fs, path::PathBuf};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;
const CHOICES: [(&str, &str, &str); 3] = [
    ("standard", "ggx", "standard"),
    ("lambert", "lambert", "standard"),
    ("short-range", "ggx", "short_range"),
];

fn main() -> Result<()> {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    let [root, out, mode] = args.as_slice() else {
        return Err(
            "Expected resource root, new output directory and baseline, author or sealed".into(),
        );
    };
    let root = PathBuf::from(root);
    let out = PathBuf::from(out);
    let mode = mode.to_str().ok_or("Invalid mode")?;
    if !matches!(mode, "baseline" | "author" | "sealed") {
        return Err("Expected baseline, author or sealed".into());
    }
    fs::create_dir(&out)?;
    let before = shader_performance().dxc_invocations;
    let mut adapters = BTreeMap::new();
    for (name, path, pass) in [
        ("forward", RenderPath::Forward, "geometry"),
        ("deferred", RenderPath::Deferred, "lighting"),
    ] {
        let mut author = (mode != "sealed")
            .then(|| VulkanRenderer::new_at(root.clone()))
            .transpose()?;
        for (which, model, policy) in CHOICES {
            if mode == "baseline" && which != "standard" {
                continue;
            }
            let case = format!("{name}-{which}");
            let resources = root.join(&case);
            let (graph, mut sealed) = if mode == "sealed" {
                if which != "standard" && !resources.exists() {
                    continue;
                }
                let graph = serde_json::from_slice(&fs::read(resources.join("graph.json"))?)?;
                (graph, Some(VulkanRenderer::new_at(resources)?))
            } else {
                let mut graph = default_graph(path);
                if which != "standard" {
                    select(&mut graph, pass, model, policy);
                }
                let package = out.join("packages").join(&case);
                precompile_graph_at(&graph, &BTreeMap::new(), &root, &package)?;
                fs::write(
                    package.join("graph.json"),
                    serde_json::to_vec_pretty(&graph)?,
                )?;
                (graph, None)
            };
            let renderer = author
                .as_mut()
                .or(sealed.as_mut())
                .ok_or("Missing renderer")?;
            let frames = render_frames(renderer, &graph)?;
            let location = out.join(&case);
            fs::create_dir(&location)?;
            for (frame, rgba) in &frames {
                fs::write(location.join(format!("{frame}.rgba")), rgba)?;
            }
            if mode == "author" && which == "standard" {
                let mut explicit = graph.clone();
                select(&mut explicit, pass, "ggx", "standard");
                assert!(
                    frames == render_frames(renderer, &explicit)?,
                    "explicit defaults changed {name}"
                );
            }
            if mode == "author" && which == "short-range" {
                let restored = render_frames(renderer, &default_graph(path))?;
                for (frame, rgba) in restored {
                    let original = out.join(format!("{name}-standard/{frame}.rgba"));
                    assert!(
                        rgba == fs::read(original)?,
                        "returning to defaults changed {name}/{frame}"
                    );
                }
            }
            adapters.insert(case, renderer.device_name().to_owned());
        }
    }
    let dxc = shader_performance().dxc_invocations - before;
    if mode == "sealed" {
        assert_eq!(dxc, 0, "sealed run invoked DXC");
    }
    fs::write(
        out.join("report.json"),
        serde_json::to_vec_pretty(&json!({
            "adapters": adapters, "dxc_invocations": dxc,
        }))?,
    )?;
    Ok(())
}

fn select(graph: &mut Graph, pass: &str, model: &str, policy: &str) {
    let node = graph.nodes.iter_mut().find(|node| node.id == pass).unwrap();
    node.params["lighting_model"] = json!(model);
    node.params["shadow_policy"] = json!(policy);
}

fn render_frames(
    renderer: &mut VulkanRenderer,
    graph: &Graph,
) -> Result<BTreeMap<&'static str, Vec<u8>>> {
    let shadowed = SceneLight {
        id: 10,
        kind: LightKind::Directional,
        position: [0., 0., 9.],
        direction: [0.6, 0., -0.8],
        color: [1.; 3],
        intensity: 8.,
        range: 80.,
        inner_angle_cos: 0.866,
        outer_angle_cos: 0.7,
        shadows: Some(LightShadows { cache_static: true }),
    };
    let caster = quad(2, 0., 1.5, 1.8, [230, 180, 130, 255]);
    let receiver = quad(1, 0., 0., 10., [180, 146, 99, 255]);
    let mut blend = quad(3, 3., 1.2, 1.4, [110, 145, 190, 150]);
    blend.material.pbr.as_mut().unwrap().alpha_mode = AlphaMode::Blend;
    blend.material.base_color[3] = 0.6;
    let mut scene = SceneSnapshot {
        items: vec![receiver, caster, blend],
        environment: None,
        lights: vec![shadowed],
        time: 0.,
    };
    let camera = Camera {
        yaw: 0.,
        pitch: 0.,
        distance: 32.,
        target: [0.; 3],
    };
    let mut images = BTreeMap::new();
    for (name, light, views) in [
        ("sun", shadowed, 4),
        (
            "unshadowed-sun",
            SceneLight {
                shadows: None,
                ..shadowed
            },
            0,
        ),
        (
            "point",
            SceneLight {
                kind: LightKind::Point,
                intensity: 65.,
                ..shadowed
            },
            6,
        ),
    ] {
        scene.lights[0] = light;
        let frame = renderer.render(
            &scene,
            camera,
            192,
            144,
            graph,
            &BTreeMap::new(),
            &RenderOverrides::default(),
        )?;
        let work = renderer
            .last_frame_work()
            .ok_or("No completed renderer work")?;
        assert!(frame.is_valid() && frame.stats.shaded_pixels > 100);
        assert_eq!(work.shadow_views, views);
        images.insert(name, frame.rgba);
    }
    Ok(images)
}

fn quad(id: u64, x: f32, z: f32, radius: f32, color: [u8; 4]) -> RenderItem {
    RenderItem {
        id,
        mesh: Mesh {
            vertices: vec![
                [x - radius, -radius, z],
                [x + radius, -radius, z],
                [x + radius, radius, z],
                [x - radius, radius, z],
            ],
            triangles: vec![[0, 1, 2], [0, 2, 3]],
            ..Default::default()
        },
        model: identity_matrix(),
        color,
        material: Material {
            pbr: Some(MetallicRoughness {
                metallic: 0.1,
                roughness: 0.48,
                double_sided: true,
                ..Default::default()
            }),
            ..Default::default()
        },
    }
}
