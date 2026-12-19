//! Offscreen GPU correctness probe; timings here are not Player performance evidence.
use module_engine_core::{
    AlphaMode, Camera, Frame, Material, Mesh, MetallicRoughness, RenderItem, RenderOverrides,
    SceneChange, SceneChangeKind, SceneSnapshot, SceneUpdate, Transform,
};
use module_engine_vulkan::{
    RenderPath, ResidentScene, SceneCulling, SceneInput, VulkanRenderer, default_graph,
};
use serde_json::json;
use std::{collections::BTreeMap, fs, path::Path};

fn cube(id: u64, at: [f32; 3], scale: [f32; 3], surface: Option<MetallicRoughness>) -> RenderItem {
    RenderItem {
        id,
        mesh: Mesh::cube(),
        model: Transform {
            translation: at,
            scale,
            ..Default::default()
        }
        .matrix(),
        color: [190, 150, 100, 255],
        material: Material {
            pbr: surface,
            ..Default::default()
        },
    }
}

fn fixture(case: &str) -> SceneSnapshot {
    let opaque = || MetallicRoughness {
        metallic: 0.,
        double_sided: true,
        ..Default::default()
    };
    let mut items = vec![cube(1, [-1.5, 0., 1.], [1.5, 2.5, 0.05], Some(opaque()))];
    // Small objects behind the large wall, small enough to become occlusion candidates.
    for i in 0..48 {
        items.push(cube(
            2 + i,
            [-2.7 + (i % 6) as f32 * 0.4, -2. + (i / 6) as f32 * 0.5, -1.],
            [0.08; 3],
            Some(opaque()),
        ));
    }
    // Visible object behind the excluded surface: using that surface as solid depth is unsafe.
    items.push(cube(100, [2.0, 0., -1.], [0.16; 3], Some(opaque())));
    if case != "control" {
        let mut material = opaque();
        match case {
            "one-sided" => material.double_sided = false,
            "mask" => material.alpha_mode = AlphaMode::Mask,
            "blend" | "blend-overlap" => material.alpha_mode = AlphaMode::Blend,
            "opaque" | "low-wall" | "thin-wall" => {}
            "excluded-only" => {
                material.alpha_mode = AlphaMode::Blend;
                items.remove(0);
            }
            "no-seed" => material.double_sided = false,
            _ => panic!("unknown case"),
        }
        let mut object = cube(101, [2., 0., 1.], [1., 2., 0.015], Some(material));
        if matches!(case, "mask" | "blend" | "excluded-only") {
            object.material.base_color[3] = 0.;
        }
        // Back-facing one-sided quad, rather than a cube with visible front faces.
        if case == "one-sided" {
            object.mesh = Mesh {
                vertices: vec![[-1., -1., 0.], [1., -1., 0.], [1., 1., 0.], [-1., 1., 0.]],
                triangles: vec![[2, 1, 0], [3, 2, 0]],
                ..Default::default()
            };
        }
        items.push(object);
        if case == "blend-overlap" {
            for (id, z, color, alpha) in [
                (102, 2., [230, 40, 60, 255], 0.35),
                (103, 0., [30, 180, 250, 255], 0.65),
            ] {
                let mut surface = cube(
                    id,
                    [0.5, 0., z],
                    [2.0, 1.2, 0.03],
                    Some(MetallicRoughness {
                        alpha_mode: AlphaMode::Blend,
                        ..opaque()
                    }),
                );
                surface.color = color;
                surface.material.base_color[3] = alpha;
                items.push(surface);
            }
        }
    }
    // Always include a frustum rejection control.
    items.push(cube(200, [10000., 0., 0.], [0.1; 3], Some(opaque())));
    if case == "no-seed" {
        for item in &mut items {
            item.material.pbr.as_mut().unwrap().double_sided = false;
        }
    }
    if case == "low-wall" {
        items[0].model = Transform {
            translation: [-1.5, -1.6, 1.],
            scale: [1.5, 0.4, 0.05],
            ..Default::default()
        }
        .matrix();
    }
    if case == "thin-wall" {
        items[0].model[2][2] = 0.00001;
    }
    SceneSnapshot {
        items,
        ..Default::default()
    }
}

fn save(path: &Path, frame: &Frame) -> Result<(), Box<dyn std::error::Error>> {
    let mut encoder = png::Encoder::new(
        fs::File::create(path)?,
        frame.width as u32,
        frame.height as u32,
    );
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    encoder.write_header()?.write_image_data(&frame.rgba)?;
    Ok(())
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let out = std::path::PathBuf::from(
        std::env::args_os()
            .nth(1)
            .ok_or("output directory required")?,
    );
    fs::create_dir_all(&out)?;
    let mut renderer = VulkanRenderer::new()?;
    assert!(
        renderer.capabilities().hiz_occlusion_culling,
        "physical Hi-Z capability required"
    );
    renderer.set_culling_stats(true);
    let mut report = vec![];
    for path in [RenderPath::Forward, RenderPath::Deferred] {
        for case in [
            "control",
            "one-sided",
            "mask",
            "blend",
            "opaque",
            "excluded-only",
            "blend-overlap",
            "no-seed",
            "low-wall",
            "thin-wall",
        ] {
            let snapshot = fixture(case);
            let dir = out.join(format!("{path:?}-{case}"));
            fs::create_dir_all(&dir)?;
            fs::write(
                dir.join("input.json"),
                serde_json::to_vec_pretty(&snapshot)?,
            )?;
            let mut images = vec![];
            // Snapshot is the unchanged expanded submission/reference path,
            // including the original sorted transparency and logical material rows.
            let reference = renderer.render_scene(
                SceneInput::Snapshot(&snapshot),
                Camera {
                    yaw: 0.,
                    pitch: 0.,
                    distance: 10.,
                    target: [0.; 3],
                },
                640,
                480,
                &default_graph(path),
                &BTreeMap::new(),
                &RenderOverrides::default(),
            )?;
            save(&dir.join("expanded.png"), &reference)?;
            for mode in [SceneCulling::Off, SceneCulling::Frustum, SceneCulling::HiZ] {
                let mut scene = ResidentScene::default();
                scene.apply(SceneUpdate::Reset {
                    revision: 1,
                    snapshot: snapshot.clone(),
                })?;
                renderer.set_scene_culling(mode);
                let frame = renderer.render_scene(
                    SceneInput::Retained(&mut scene),
                    Camera {
                        yaw: 0.,
                        pitch: 0.,
                        distance: 10.,
                        target: [0.; 3],
                    },
                    640,
                    480,
                    &default_graph(path),
                    &BTreeMap::new(),
                    &RenderOverrides::default(),
                )?;
                let work = renderer.last_frame_work().unwrap();
                save(&dir.join(format!("{mode:?}.png")), &frame)?;
                images.push(frame.rgba);
                if mode == SceneCulling::HiZ {
                    if case == "no-seed" {
                        assert_eq!(work.culling_mode, Some(SceneCulling::Frustum));
                        assert_eq!(work.hiz_fallback_reason, Some("no_eligible_depth_seed"));
                    } else {
                        assert_eq!(work.culling_mode, Some(SceneCulling::HiZ), "{case}");
                        if !matches!(case, "excluded-only") {
                            let stats = work.culling_stats.unwrap();
                            assert!(
                                stats.occluders > 0 && stats.visible < stats.frustum_candidates,
                                "positive occlusion control {case}"
                            );
                        }
                    }
                }
                report.push(json!({"path": format!("{path:?}"), "case": case, "requested": mode, "work": work}));
            }
            assert_eq!(images[0], images[1], "frustum pixels {case}");
            assert_eq!(images[0], images[2], "Hi-Z pixels {case}");
            assert_eq!(
                images[0], reference.rgba,
                "expanded compatibility pixels {case}"
            );
        }
    }
    // Reuse one scene and its physical slots. Material edits must refresh the
    // seed bit; moved/removed seeds must not leave stale depth. Inserting after
    // removal also separates physical material slots from logical draw order.
    for path in [RenderPath::Forward, RenderPath::Deferred] {
        let mut source = ResidentScene::default();
        let initial = fixture("blend-overlap");
        let wall = initial.items[0].clone();
        source.apply(SceneUpdate::Reset {
            revision: 0,
            snapshot: initial,
        })?;
        let camera = Camera {
            yaw: 0.,
            pitch: 0.,
            distance: 10.,
            target: [0.; 3],
        };
        for (revision, phase) in ["initial", "move", "mask", "restore", "remove", "insert"]
            .into_iter()
            .enumerate()
        {
            if revision > 0 {
                let mut changed = wall.clone();
                let kind = match phase {
                    "move" => {
                        changed.model[0][3] = -100.;
                        SceneChangeKind::Edited {
                            moved: true,
                            mesh_changed: false,
                            material_changed: false,
                        }
                    }
                    "mask" => {
                        changed.material.pbr.as_mut().unwrap().alpha_mode = AlphaMode::Mask;
                        changed.material.base_color[3] = 0.;
                        SceneChangeKind::Edited {
                            moved: true,
                            mesh_changed: false,
                            material_changed: true,
                        }
                    }
                    "restore" => SceneChangeKind::Edited {
                        moved: false,
                        mesh_changed: false,
                        material_changed: true,
                    },
                    "remove" => SceneChangeKind::Removed,
                    "insert" => {
                        changed.id = 201;
                        SceneChangeKind::Spawned
                    }
                    _ => unreachable!(),
                };
                source.apply(SceneUpdate::Delta {
                    base: revision as u64 - 1,
                    revision: revision as u64,
                    time: 0.,
                    lights: &[],
                    environment: None,
                    changes: &[SceneChange {
                        id: changed.id,
                        kind,
                        items: if phase == "remove" {
                            &[]
                        } else {
                            std::slice::from_ref(&changed)
                        },
                    }],
                })?;
            }
            renderer.set_scene_culling(SceneCulling::HiZ);
            let actual = renderer.render_scene(
                SceneInput::Retained(&mut source),
                camera,
                640,
                480,
                &default_graph(path),
                &BTreeMap::new(),
                &RenderOverrides::default(),
            )?;
            let work = renderer.last_frame_work().unwrap();
            let expected = renderer.render_scene(
                SceneInput::Snapshot(source.snapshot()?),
                camera,
                640,
                480,
                &default_graph(path),
                &BTreeMap::new(),
                &RenderOverrides::default(),
            )?;
            let dir = out.join(format!("{path:?}-delta-{phase}"));
            fs::create_dir_all(&dir)?;
            save(&dir.join("HiZ.png"), &actual)?;
            save(&dir.join("expanded.png"), &expected)?;
            assert_eq!(actual.rgba, expected.rgba, "{path:?} delta {phase}");
            report.push(json!({"path":format!("{path:?}"),"case":format!("delta-{phase}"),"requested":SceneCulling::HiZ,"work":work}));
        }
    }
    fs::write(
        out.join("report.json"),
        serde_json::to_vec_pretty(
            &json!({"adapter": renderer.device_name(), "capabilities": renderer.capabilities(), "mode": "offscreen", "results": report}),
        )?,
    )?;
    Ok(())
}
