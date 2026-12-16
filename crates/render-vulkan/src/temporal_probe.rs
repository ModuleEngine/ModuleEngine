use super::*;
use crate::RenderPath;
use module_engine_core::{RenderItem, SceneUpdate, identity_matrix};
use serde_json::json;
use std::{hint::black_box, time::Instant};

fn subdivided_cube(n: usize) -> Mesh {
    let cube = Mesh::cube();
    let mut mesh = Mesh::default();
    for [ia, ib, ic] in cube.triangles {
        let [a, b, c] = [cube.vertices[ia], cube.vertices[ib], cube.vertices[ic]];
        let point = |i: usize, j: usize| {
            std::array::from_fn(|k| {
                a[k] + (b[k] - a[k]) * i as f32 / n as f32 + (c[k] - a[k]) * j as f32 / n as f32
            })
        };
        for i in 0..n {
            for j in 0..n - i {
                let mut triangle = |p: [[f32; 3]; 3]| {
                    let first = mesh.vertices.len();
                    mesh.vertices.extend(p);
                    mesh.triangles.push([first, first + 1, first + 2]);
                };
                triangle([point(i, j), point(i + 1, j), point(i, j + 1)]);
                if i + j + 1 < n {
                    triangle([point(i + 1, j), point(i + 1, j + 1), point(i, j + 1)]);
                }
            }
        }
    }
    mesh
}

#[test]
#[ignore = "explicit serialized queue GPU/CPU diagnostic"]
fn taa_cost_probe() {
    let output =
        std::path::PathBuf::from(std::env::var_os("ME_TAA_PROBE_OUTPUT").expect("probe output"));
    std::fs::create_dir_all(&output).unwrap();
    let heavy = subdivided_cube(24);
    let mut cpu = Vec::new();
    for instances in [1, 64] {
        for round in 0..9 {
            let began = Instant::now();
            let mut checksum = 0;
            for _ in 0..20 {
                for _ in 0..instances {
                    checksum ^= mesh_identity(black_box(&heavy));
                }
            }
            black_box(checksum);
            cpu.push(json!({"instances":instances,"round":round,"ms_per_frame":began.elapsed().as_secs_f64()*1000./20.}));
        }
    }
    let mut gpu = Vec::new();
    for count in [1, 48] {
        let mut scene = SceneSnapshot::default();
        for i in 0..count {
            let mut model = identity_matrix();
            model[0][0] = 0.35;
            model[1][1] = 0.35;
            model[2][2] = 0.35;
            model[0][3] = if i % 3 == 0 && count > 1 {
                1000. + i as f32
            } else {
                (i % 7) as f32 * 0.7 - 2.
            };
            model[1][3] = ((i / 7) % 5) as f32 * 0.7 - 1.;
            scene.items.push(RenderItem {
                id: i as u64 + 1,
                mesh: heavy.clone(),
                model,
                color: [180, 120, 75, 255],
                material: Default::default(),
            });
        }
        for path in [RenderPath::Forward, RenderPath::Deferred] {
            for taa in [false, true] {
                for culling in [SceneCulling::Off, SceneCulling::Frustum, SceneCulling::HiZ] {
                    let mut renderer = VulkanRenderer::new().unwrap();
                    renderer.set_detailed_stats(true);
                    renderer.set_culling_stats(true);
                    renderer.set_frame_profiling(true);
                    renderer.set_scene_culling(culling);
                    let mut retained = resident::ResidentScene::default();
                    retained
                        .apply(SceneUpdate::Reset {
                            revision: 0,
                            snapshot: scene.clone(),
                        })
                        .unwrap();
                    let graph = crate::temporal_graph(path);
                    let overrides = RenderOverrides {
                        enabled: BTreeMap::from([("taa".into(), taa), ("aa".into(), !taa)]),
                        ..Default::default()
                    };
                    for frame in 0..20 {
                        let camera = Camera {
                            yaw: 0.55 + frame as f32 * 0.0005,
                            ..Default::default()
                        };
                        let began = Instant::now();
                        let image = renderer
                            .render_scene(
                                SceneInput::Retained(&mut retained),
                                camera,
                                480,
                                270,
                                &graph,
                                &BTreeMap::new(),
                                &overrides,
                            )
                            .unwrap();
                        let elapsed = began.elapsed().as_secs_f64() * 1000.;
                        let work = renderer.last_frame_work().unwrap();
                        if frame >= 8 {
                            gpu.push(json!({"count":count,"path":format!("{path:?}"),"taa":taa,"requested_culling":culling,"frame":frame,"adapter":renderer.device_name(),"offscreen_call_ms":elapsed,"work":work,"timings":image.timings}));
                        }
                        if frame == 19 {
                            let label = format!("c{count}-{path:?}-taa{taa}-{culling:?}");
                            let file =
                                std::fs::File::create(output.join(format!("{label}.png"))).unwrap();
                            let mut encoder = png::Encoder::new(file, 480, 270);
                            encoder.set_color(png::ColorType::Rgba);
                            encoder.set_depth(png::BitDepth::Eight);
                            encoder
                                .write_header()
                                .unwrap()
                                .write_image_data(&image.rgba)
                                .unwrap();
                        }
                    }
                }
            }
        }
    }
    let animation = animation_samples(&output);
    let result = json!({"animation":animation,"schema_version":1,"kind":"offscreen_diagnostic_not_player_acceptance","vertices":heavy.vertices.len(),"triangles":heavy.triangles.len(),"cpu_full_hash":cpu,"gpu":gpu});
    std::fs::write(
        output.join("probe.json"),
        serde_json::to_vec_pretty(&result).unwrap(),
    )
    .unwrap();
}

struct ProbeSkin {
    bind: Mesh,
    influences: [module_engine_core::SkinInfluences; 1],
}
impl module_engine_core::SkinGeometry for ProbeSkin {
    fn bind_mesh(&self) -> &Mesh {
        &self.bind
    }
    fn influences(&self) -> &[module_engine_core::SkinInfluences] {
        &self.influences
    }
    fn deform_cpu(&self, palette: &[[[f32; 4]; 4]]) -> Result<Mesh, String> {
        let mut mesh = self.bind.clone();
        for vertex in &mut mesh.vertices {
            *vertex = module_engine_core::transform_point(palette[0], *vertex);
        }
        Ok(mesh)
    }
}

fn animation_samples(output: &std::path::Path) -> Vec<serde_json::Value> {
    use module_engine_core::{
        SceneChange, SceneChangeKind, SkinGeometry, SkinInfluences, SkinPose,
    };
    let bind = subdivided_cube(6);
    let geometry: Arc<dyn SkinGeometry> = Arc::new(ProbeSkin {
        influences: [SkinInfluences {
            joints: vec![[0; 4]; bind.vertices.len()],
            weights: vec![[1., 0., 0., 0.]; bind.vertices.len()],
        }],
        bind,
    });
    let items = |frame: usize| {
        (0..20)
            .map(|i| {
                let mut palette = identity_matrix();
                palette[0][3] = (frame as f32 * 0.07 + i as f32 * 0.2).sin() * 0.25;
                let mut mesh = geometry.bind_mesh().clone();
                mesh.skin_pose = Some(SkinPose {
                    geometry: geometry.clone(),
                    palette: Arc::from([palette]),
                    extent: 2.,
                });
                let mut model = identity_matrix();
                for (axis, row) in model.iter_mut().take(3).enumerate() {
                    row[axis] = 0.25;
                }
                model[0][3] = (i % 5) as f32 * 0.75 - 1.5;
                model[1][3] = (i / 5) as f32 * 0.7 - 1.;
                model[2][3] = frame as f32 * 0.002;
                RenderItem {
                    id: i as u64 + 1,
                    mesh,
                    model,
                    color: [180, 120, 75, 255],
                    material: Default::default(),
                }
            })
            .collect::<Vec<_>>()
    };
    let mut results = Vec::new();
    for path in [RenderPath::Forward, RenderPath::Deferred] {
        for taa in [false, true] {
            for culling in [SceneCulling::Off, SceneCulling::Frustum] {
                let mut renderer = VulkanRenderer::new().unwrap();
                renderer.set_detailed_stats(true);
                renderer.set_culling_stats(true);
                renderer.set_frame_profiling(true);
                renderer.set_scene_culling(culling);
                let mut retained = resident::ResidentScene::default();
                retained.set_deformed_objects(&(1..=20).collect());
                retained
                    .apply(SceneUpdate::Reset {
                        revision: 0,
                        snapshot: SceneSnapshot {
                            items: items(0),
                            ..Default::default()
                        },
                    })
                    .unwrap();
                let graph = crate::temporal_graph(path);
                let overrides = RenderOverrides {
                    enabled: BTreeMap::from([("taa".into(), taa), ("aa".into(), !taa)]),
                    ..Default::default()
                };
                for frame in 0..24 {
                    if frame > 0 {
                        let current = items(frame);
                        let changes = current
                            .iter()
                            .map(|item| SceneChange {
                                id: item.id,
                                kind: SceneChangeKind::Edited {
                                    moved: true,
                                    material_changed: false,
                                    mesh_changed: true,
                                },
                                items: std::slice::from_ref(item),
                            })
                            .collect::<Vec<_>>();
                        retained
                            .apply(SceneUpdate::Delta {
                                base: frame as u64 - 1,
                                revision: frame as u64,
                                time: frame as f32 / 60.,
                                lights: &[],
                                environment: None,
                                changes: &changes,
                            })
                            .unwrap();
                    }
                    let camera = Camera {
                        yaw: 0.55 + frame as f32 * 0.0005,
                        ..Default::default()
                    };
                    let began = Instant::now();
                    let image = renderer
                        .render_scene(
                            SceneInput::Retained(&mut retained),
                            camera,
                            480,
                            270,
                            &graph,
                            &BTreeMap::new(),
                            &overrides,
                        )
                        .unwrap();
                    let elapsed = began.elapsed().as_secs_f64() * 1000.;
                    let work = renderer.last_frame_work().unwrap();
                    assert!(
                        work.skinned_vertices > 0,
                        "probe must execute actual GPU skinning"
                    );
                    if frame >= 8 {
                        results.push(json!({"path":format!("{path:?}"),"taa":taa,"requested_culling":culling,"frame":frame,"adapter":renderer.device_name(),"offscreen_call_ms":elapsed,"work":work,"timings":image.timings}));
                        let file = std::fs::File::create(
                            output
                                .join(format!("anim-{path:?}-taa{taa}-{culling:?}-{frame:02}.png")),
                        )
                        .unwrap();
                        let mut encoder = png::Encoder::new(file, 480, 270);
                        encoder.set_color(png::ColorType::Rgba);
                        encoder.set_depth(png::BitDepth::Eight);
                        encoder
                            .write_header()
                            .unwrap()
                            .write_image_data(&image.rgba)
                            .unwrap();
                    }
                }
            }
        }
    }
    results
}
