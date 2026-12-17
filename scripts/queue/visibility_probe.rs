//! Explicit queue-only renderer payload; copied into an isolated example before building.
use module_engine_core::{
    AlphaMode, Camera, LightKind, LightShadows, Material, Mesh, MetallicRoughness, RenderItem,
    RenderOverrides, SceneLight, SceneSnapshot, SceneUpdate, TextureImage, identity_matrix,
    multiply_matrices,
};
use module_engine_vulkan::{
    RenderPath, ResidentScene, SceneCulling, SceneInput, VulkanRenderer, default_graph,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    io::Write,
    path::Path,
    sync::Arc,
    time::Instant,
};

#[derive(Clone, Serialize, Deserialize)]
struct Sample {
    sample_index: usize,
    tick: u64,
    phase: String,
    camera: Camera,
}

fn route() -> Vec<Sample> {
    #[derive(Deserialize)]
    struct Route {
        cameras: Vec<Sample>,
    }
    serde_json::from_str::<Route>(include_str!(
        "../../../examples/bench/visibility/camera-route-v1.json"
    ))
    .expect("tracked route must decode")
    .cameras
}

fn box_item(
    id: u64,
    position: [f32; 3],
    scale: [f32; 3],
    color: [u8; 4],
    subdivisions: usize,
) -> RenderItem {
    let cube = Mesh::cube();
    let mut mesh = Mesh::default();
    // Independent face grids increase real vertex/raster work without overlapping triangles.
    for triangle in cube.triangles {
        let [a, b, c] = triangle.map(|i| cube.vertices[i]);
        for y in 0..subdivisions {
            for x in 0..subdivisions - y {
                let point = |x: usize, y: usize| {
                    std::array::from_fn(|axis| {
                        a[axis]
                            + (b[axis] - a[axis]) * x as f32 / subdivisions as f32
                            + (c[axis] - a[axis]) * y as f32 / subdivisions as f32
                    })
                };
                let mut add = |points: [[f32; 3]; 3]| {
                    let start = mesh.vertices.len();
                    mesh.vertices.extend(points);
                    mesh.texcoords
                        .extend(points.map(|p| [(p[0] + 1.) * 0.5, (p[1] + 1.) * 0.5]));
                    mesh.triangles.push([start, start + 1, start + 2]);
                };
                add([point(x, y), point(x + 1, y), point(x, y + 1)]);
                if x + y + 1 < subdivisions {
                    add([point(x + 1, y), point(x + 1, y + 1), point(x, y + 1)]);
                }
            }
        }
    }
    let mut model = identity_matrix();
    for axis in 0..3 {
        model[axis][axis] = scale[axis];
        model[axis][3] = position[axis];
    }
    RenderItem {
        id,
        mesh,
        model,
        color,
        material: Material {
            pbr: Some(MetallicRoughness {
                metallic: 0.,
                roughness: 0.75,
                double_sided: true,
                ..Default::default()
            }),
            ..Default::default()
        },
    }
}

fn foliage_mesh() -> Mesh {
    let mut mesh = Mesh::default();
    for plane in 0..3 {
        let angle = plane as f32 * std::f32::consts::PI / 3.;
        let (s, c) = angle.sin_cos();
        let start = mesh.vertices.len();
        mesh.vertices
            .extend([[-c, -1., -s], [c, -1., s], [c, 1., s], [-c, 1., -s]]);
        mesh.texcoords
            .extend([[0., 1.], [1., 1.], [1., 0.], [0., 0.]]);
        mesh.triangles
            .extend([[start, start + 1, start + 2], [start, start + 2, start + 3]]);
    }
    mesh
}

fn foliage_texture() -> Arc<TextureImage> {
    let mut rgba8 = Vec::new();
    let leaves = [
        (-0.32, -0.55),
        (0.32, -0.35),
        (-0.34, -0.10),
        (0.32, 0.15),
        (-0.28, 0.40),
        (0.24, 0.62),
        (0., 0.80),
    ];
    for row in 0..32 {
        for column in 0..32 {
            let x = (column as f32 + 0.5) / 16. - 1.;
            let y = 1. - (row as f32 + 0.5) / 16.;
            let stem = x.abs() < 0.045 && (-0.95..0.83).contains(&y);
            let mut edge = f32::INFINITY;
            let mut branch = false;
            for (cx, cy) in leaves {
                edge = edge.min(((x - cx) / 0.25).powi(2) + ((y - cy) / 0.13).powi(2));
                if cx != 0. {
                    let t = x / cx;
                    branch |= (0.0..1.0).contains(&t) && (y - (cy - 0.15 + 0.15 * t)).abs() < 0.025;
                }
            }
            let alpha = if stem || branch || edge < 0.80 {
                255
            } else if edge < 1.15 {
                144
            } else {
                0
            };
            rgba8.extend(if stem || branch {
                [100, 70, 30, alpha]
            } else {
                [40, 160, 50, alpha]
            });
        }
    }
    Arc::new(TextureImage {
        width: 32,
        height: 32,
        rgba8,
        blocks: None,
    })
}

fn scene(
    tick: u64,
    variant: &str,
    library: &mut module_engine_content::ContentLibrary,
    fox: &str,
) -> Result<SceneSnapshot, String> {
    if variant == "zero" {
        return Ok(SceneSnapshot {
            items: [-5., 0., 5.]
                .into_iter()
                .enumerate()
                .map(|(i, x)| {
                    box_item(i as u64 + 1, [x, 0., 0.], [1.; 3], [130, 150, 180, 255], 24)
                })
                .collect(),
            ..Default::default()
        });
    }
    let mut items = Vec::new();
    let mut next = 1;
    let mut add = |p, s, c, n| {
        items.push(box_item(next, p, s, c, n));
        next += 1;
    };
    add([0., -1.5, 0.], [30., 0.3, 30.], [90, 100, 90, 255], 1);
    for z in 0..8 {
        for x in 0..10 {
            add(
                [x as f32 * 3. - 13.5, 0., -z as f32 * 3.],
                [0.7, 1., 0.7],
                [130, 150, 180, 255],
                24,
            );
        }
    }
    // Street walls leave a central entrance. Interior roof/side walls are opaque occluders.
    if variant != "zero" {
        add([-9., 2., 3.], [6., 3.5, 0.5], [130, 100, 80, 255], 1);
        add([9., 2., 3.], [6., 3.5, 0.5], [130, 100, 80, 255], 1);
        add([-5., 2., -9.], [0.4, 3.5, 9.], [100, 110, 130, 255], 1);
        add([5., 2., -9.], [0.4, 3.5, 9.], [100, 110, 130, 255], 1);
        add([0., 5.5, -9.], [5., 0.4, 9.], [110, 110, 120, 255], 1);
    }
    // Small foliage and transparent surfaces use the same geometry in both variants.
    for i in 0..16 {
        let center = [[-9., 6.], [9., 6.], [-9., -12.], [9., -12.]][i / 4];
        let local = i % 4;
        add(
            [
                center[0] + (local % 2) as f32 * 1.1 - 0.55,
                0.,
                center[1] + (local / 2) as f32 * 1.1 - 0.55,
            ],
            [0.7, 1.3, 0.7],
            [60, 160, 65, 255],
            1,
        );
    }
    drop(add);
    let foliage = foliage_texture();
    for item in items.iter_mut().rev().take(16) {
        item.mesh = foliage_mesh();
        item.material.base_color_texture = Some(Arc::clone(&foliage));
    }
    if matches!(variant, "mixed" | "mask" | "blend" | "single_sided") {
        for (i, item) in items.iter_mut().rev().take(16).enumerate() {
            let pbr = item.material.pbr.as_mut().unwrap();
            pbr.alpha_mode = match variant {
                "mask" => AlphaMode::Mask,
                "blend" => AlphaMode::Blend,
                "single_sided" => AlphaMode::Opaque,
                _ if i % 2 == 0 => AlphaMode::Mask,
                _ => AlphaMode::Blend,
            };
            pbr.double_sided = match variant {
                "single_sided" => false,
                "mixed" => i % 3 != 0,
                _ => true,
            };
        }
    }
    let model = library.load_model(fox)?;
    for i in 0..6 {
        let time = tick as f32 / 60. + i as f32 * 0.17;
        let posed = model.sample_clip(i % 3, time)?;
        for mut primitive in posed {
            // Explicit opaque positive control. Mixed retains the imported material.
            if variant != "mixed" {
                if let Some(pbr) = primitive.material.pbr.as_mut() {
                    pbr.alpha_mode = AlphaMode::Opaque;
                    pbr.double_sided = true;
                }
            }
            let mut owner = identity_matrix();
            for (axis, row) in owner.iter_mut().enumerate().take(3) {
                row[axis] = 0.025;
            }
            owner[0][3] = i as f32 * 2. - 5.;
            owner[2][3] = -5.;
            items.push(RenderItem {
                id: 1000 + i as u64,
                mesh: primitive.mesh,
                model: multiply_matrices(owner, primitive.transform),
                material: primitive.material,
                color: [255; 4],
            });
        }
    }
    Ok(SceneSnapshot {
        items,
        time: tick as f32 / 60.,
        environment: None,
        lights: vec![SceneLight {
            id: 9000,
            kind: LightKind::Directional,
            position: [0.; 3],
            direction: [0.3, -0.8, -0.4],
            color: [1.; 3],
            intensity: 3.,
            range: 100.,
            inner_angle_cos: 0.8,
            outer_angle_cos: 0.7,
            shadows: Some(LightShadows { cache_static: true }),
        }],
    })
}

fn write_png(path: &Path, rgba: &[u8], size: [usize; 2]) -> Result<(), String> {
    let mut encoder = png::Encoder::new(
        std::fs::File::create(path).map_err(|e| e.to_string())?,
        size[0] as u32,
        size[1] as u32,
    );
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    encoder
        .write_header()
        .map_err(|e| e.to_string())?
        .write_image_data(rgba)
        .map_err(|e| e.to_string())
}

fn capture(archive: &Path, rgba: &[u8], size: [usize; 2]) -> Result<String, String> {
    let raw = format!("{:x}", Sha256::digest(rgba));
    let name = format!("{}x{}-{raw}.png", size[0], size[1]);
    let path = archive.join(&name);
    let receipt = archive.join(format!("{name}.sha256"));
    if !path.exists() {
        let bytes: u64 = std::fs::read_dir(archive)
            .map_err(|e| e.to_string())?
            .map(|e| e.and_then(|v| v.metadata()).map(|m| m.len()))
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| e.to_string())?
            .into_iter()
            .sum();
        if bytes + rgba.len() as u64 * 2 > 3 * 1024 * 1024 * 1024 {
            return Err("capture archive budget exceeded".into());
        }
        write_png(&path, rgba, size)?;
        let hash = format!(
            "{:x}",
            Sha256::digest(std::fs::read(&path).map_err(|e| e.to_string())?)
        );
        std::fs::write(&receipt, hash).map_err(|e| e.to_string())?;
    }
    let expected = std::fs::read_to_string(receipt).map_err(|e| e.to_string())?;
    let actual = format!(
        "{:x}",
        Sha256::digest(std::fs::read(path).map_err(|e| e.to_string())?)
    );
    if expected != actual {
        return Err("capture archive checksum differs".into());
    }
    Ok(name)
}

fn main() -> Result<(), String> {
    let args: Vec<_> = std::env::args().collect();
    let out = Path::new(args.get(1).ok_or("output directory required")?);
    if out.exists() {
        return Err("output must be a new directory".into());
    }
    let fox = args.get(2).ok_or("project-relative Fox.glb required")?;
    let archive = Path::new(args.get(3).ok_or("capture archive required")?);
    std::fs::create_dir_all(archive).map_err(|e| e.to_string())?;
    let root = std::env::var_os("MODULE_ENGINE_RESOURCE_ROOT")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| Path::new(env!("CARGO_MANIFEST_DIR")).join("../.."));
    let fox_path = Path::new(fox);
    let mut library = module_engine_content::ContentLibrary::new(
        fox_path.parent().ok_or("Fox parent required")?,
    )?;
    let fox = fox_path
        .file_name()
        .and_then(|s| s.to_str())
        .ok_or("Fox name required")?;
    let model = library.load_model(fox)?;
    if model.animation_clips().len() < 3 {
        return Err("Fox must contain three clips".into());
    }
    let clip_names: Vec<_> = model
        .animation_clips()
        .iter()
        .take(3)
        .map(|c| c.name.as_deref().unwrap_or(""))
        .collect();
    if clip_names != ["Survey", "Walk", "Run"] {
        return Err("unexpected Fox clip order".into());
    }
    std::fs::create_dir_all(out).map_err(|e| e.to_string())?;
    let size = [1920, 1080];
    let route = route();
    std::fs::write(
        out.join("camera-route-v1.json"),
        serde_json::to_vec_pretty(&serde_json::json!({"schema":"camera-route-v1","cameras":route}))
            .unwrap(),
    )
    .map_err(|e| e.to_string())?;
    let mut renderer = VulkanRenderer::new_at(root).map_err(|e| e.to_string())?;
    renderer.set_culling_stats(true);
    renderer.set_detailed_stats(true);
    renderer.set_frame_profiling(true);
    let graph = default_graph(RenderPath::Forward);
    let mut records = Vec::new();
    let mut trace = std::fs::File::create(out.join("records.jsonl")).map_err(|e| e.to_string())?;
    let mut correct = true;
    for variant in ["opaque", "mixed", "mask", "blend", "single_sided", "zero"] {
        for sample in &route {
            if variant == "zero" && sample.sample_index != 0 {
                continue;
            }
            if matches!(variant, "mask" | "blend" | "single_sided")
                && ![0, 3, 6, 9].contains(&sample.sample_index)
            {
                continue;
            }
            let camera = if variant == "zero" {
                Camera {
                    yaw: 0.,
                    pitch: 0.,
                    distance: 25.,
                    target: [0.; 3],
                }
            } else {
                sample.camera
            };
            let snapshot = scene(sample.tick, variant, &mut library, fox)?;
            let scene_time_seconds = snapshot.time;
            let mut pose_digests: BTreeMap<u64, Sha256> = BTreeMap::new();
            for item in snapshot.items.iter().filter(|i| i.id >= 1000) {
                let digest = pose_digests.entry(item.id).or_default();
                for vertex in &item.mesh.vertices {
                    for coordinate in vertex {
                        digest.update(coordinate.to_le_bytes());
                    }
                }
            }
            let pose_hashes: BTreeMap<_, _> = pose_digests
                .into_iter()
                .map(|(id, hash)| (id, format!("{:x}", hash.finalize())))
                .collect();
            let scene_objects = snapshot.items.len();
            let eligible_depth_seed_objects = snapshot
                .items
                .iter()
                .filter(|item| {
                    item.material
                        .pbr
                        .as_ref()
                        .is_none_or(|p| p.alpha_mode == AlphaMode::Opaque && p.double_sided)
                })
                .count();
            let triangles: usize = snapshot.items.iter().map(|i| i.mesh.triangles.len()).sum();
            let mut resident = ResidentScene::default();
            resident
                .apply(SceneUpdate::Reset {
                    revision: 0,
                    snapshot,
                })
                .map_err(|e| e.to_string())?;
            let mut reference = None;
            let mut reference_image = None;
            for round in 0..3 {
                let mut modes = vec![
                    ("off", SceneCulling::Off),
                    ("frustum", SceneCulling::Frustum),
                    ("hi_z", SceneCulling::HiZ),
                ];
                if round % 2 == 1 {
                    modes.reverse();
                }
                for (mode_name, mode) in modes {
                    renderer.set_scene_culling(mode);
                    for _ in 0..3 {
                        renderer
                            .render_scene(
                                SceneInput::Retained(&mut resident),
                                camera,
                                size[0],
                                size[1],
                                &graph,
                                &BTreeMap::new(),
                                &RenderOverrides::default(),
                            )
                            .map_err(|e| e.to_string())?;
                    }
                    let mut rows = Vec::new();
                    let mut last = None;
                    let mut different_samples = Vec::new();
                    let mut frame_images = Vec::new();
                    for _ in 0..12 {
                        let start = Instant::now();
                        let frame = renderer
                            .render_scene(
                                SceneInput::Retained(&mut resident),
                                camera,
                                size[0],
                                size[1],
                                &graph,
                                &BTreeMap::new(),
                                &RenderOverrides::default(),
                            )
                            .map_err(|e| e.to_string())?;
                        let synchronous_ms = start.elapsed().as_secs_f64() * 1000.;
                        let captured = capture(archive, &frame.rgba, size)?;
                        if reference.is_none() {
                            reference = Some(frame.rgba.clone());
                            reference_image = Some(captured.clone());
                        }
                        frame_images.push(captured);
                        let different = reference
                            .as_ref()
                            .unwrap()
                            .chunks_exact(4)
                            .zip(frame.rgba.chunks_exact(4))
                            .filter(|(a, b)| a != b)
                            .count();
                        different_samples.push(different);
                        correct &= different == 0;
                        rows.push(serde_json::json!({"synchronous_ms":synchronous_ms,"work":renderer.last_frame_work(),"timings":frame.timings}));
                        last = Some(frame.rgba);
                    }
                    let rgba = last.unwrap();
                    let image = capture(archive, &rgba, size)?;
                    let hash = format!("{:x}", Sha256::digest(&rgba));
                    records.push(serde_json::json!({"variant":variant,"sample":sample,"actual_camera":camera,"scene_time_seconds":scene_time_seconds,"pose_hashes":pose_hashes,"round":round,"requested_mode":mode_name,"scene_objects":scene_objects,"eligible_depth_seed_objects":eligible_depth_seed_objects,"triangles_before_culling":triangles,"image":image,"reference_image":reference_image,"frame_images":frame_images,"rgba_sha256":hash,"different_pixels_from_off":different_samples.iter().max(),"different_pixel_samples":different_samples,"samples":rows}));
                    serde_json::to_writer(&mut trace, records.last().unwrap())
                        .map_err(|e| e.to_string())?;
                    writeln!(&mut trace).map_err(|e| e.to_string())?;
                    trace.flush().map_err(|e| e.to_string())?;
                }
            }
        }
    }
    // A separate controlled ablation proves overlap by image, then identifies the
    // seed/visible contribution of the hidden heavy group without guessing IDs
    // from a total counter. Shadows are off only for this premise check.
    let hidden_ids: BTreeSet<u64> = (0..8)
        .flat_map(|z| [0, 1, 8, 9].map(|x| 2 + z * 10 + x))
        .collect();
    let mut ablation = scene(270, "opaque", &mut library, fox)?;
    for light in &mut ablation.lights {
        light.shadows = None;
    }
    let hidden_triangles: usize = ablation
        .items
        .iter()
        .filter(|i| hidden_ids.contains(&i.id))
        .map(|i| i.mesh.triangles.len())
        .sum();
    let mut captures = BTreeMap::new();
    let mut ablation_rows = Vec::new();
    for removed in [false, true] {
        let mut snapshot = ablation.clone();
        if removed {
            snapshot.items.retain(|i| !hidden_ids.contains(&i.id));
        }
        let mut resident = ResidentScene::default();
        resident
            .apply(SceneUpdate::Reset {
                revision: 0,
                snapshot,
            })
            .map_err(|e| e.to_string())?;
        for (mode_name, mode) in [("off", SceneCulling::Off), ("hi_z", SceneCulling::HiZ)] {
            renderer.set_scene_culling(mode);
            let mut last = None;
            for _ in 0..4 {
                last = Some(
                    renderer
                        .render_scene(
                            SceneInput::Retained(&mut resident),
                            route[3].camera,
                            size[0],
                            size[1],
                            &graph,
                            &BTreeMap::new(),
                            &RenderOverrides::default(),
                        )
                        .map_err(|e| e.to_string())?,
                );
            }
            let frame = last.unwrap();
            let key = format!("{}-{mode_name}", if removed { "removed" } else { "full" });
            let work = renderer.last_frame_work().unwrap();
            let image = capture(archive, &frame.rgba, size)?;
            ablation_rows.push(serde_json::json!({"key":key,"image":image,"rgba_sha256":format!("{:x}",Sha256::digest(&frame.rgba)),"work":work,"timings":frame.timings}));
            captures.insert(key, (frame.rgba, work));
        }
    }
    let overlap_confirmed = captures["full-off"].0 == captures["removed-off"].0;
    let ablation_pixels_correct = captures["full-off"].0 == captures["full-hi_z"].0
        && captures["removed-off"].0 == captures["removed-hi_z"].0;
    correct &= ablation_pixels_correct;
    let full = captures["full-hi_z"].1.culling_stats;
    let removed = captures["removed-hi_z"].1.culling_stats;
    let seed_delta = full
        .zip(removed)
        .map(|(a, b)| i64::from(a.occluders) - i64::from(b.occluders));
    let visible_delta = full
        .zip(removed)
        .map(|(a, b)| i64::from(a.visible) - i64::from(b.visible));
    let frustum_delta = full
        .zip(removed)
        .map(|(a, b)| i64::from(a.frustum_candidates) - i64::from(b.frustum_candidates));
    let same_actual_path = captures["full-hi_z"].1.culling_mode == Some(SceneCulling::HiZ)
        && captures["removed-hi_z"].1.culling_mode == Some(SceneCulling::HiZ)
        && captures["full-hi_z"].1.resident_scene
        && captures["removed-hi_z"].1.resident_scene;
    let protected_group_confirmed = overlap_confirmed
        && same_actual_path
        && frustum_delta == Some(32)
        && seed_delta == Some(32)
        && visible_delta == Some(32);
    let ablation_report = serde_json::json!({"scope":"controlled overlap/seed premise only; shadows disabled; not a performance comparison",
        "camera":route[3].camera,"tick":270,"hidden_ids":hidden_ids,"hidden_triangles":hidden_triangles,
        "overlap_confirmed_by_identical_off_rgba":overlap_confirmed,"ablation_pixels_correct":ablation_pixels_correct,
        "same_actual_resident_hiz_path":same_actual_path,"frustum_count_delta":frustum_delta,
        "seed_count_delta":seed_delta,"visible_count_delta":visible_delta,"protected_hidden_group_confirmed":protected_group_confirmed,"rows":ablation_rows});
    std::fs::write(
        out.join("seed-ablation.json"),
        serde_json::to_vec_pretty(&ablation_report).unwrap(),
    )
    .map_err(|e| e.to_string())?;
    let report = serde_json::json!({"schema":"visibility-route-v1","image_archive":archive,"scope":"synchronous renderer-only, no Player/presentation/FPS acceptance","adapter":renderer.device_name(),"capabilities":format!("{:?}",renderer.capabilities()),"size":size,"fox":fox,"records":records,"pixels_equal":correct,"seed_ablation":ablation_report});
    std::fs::write(
        out.join("result.json"),
        serde_json::to_vec_pretty(&report).unwrap(),
    )
    .map_err(|e| e.to_string())?;
    if !correct {
        return Err("culling pixels differ from Off; retain evidence".into());
    }
    Ok(())
}
