//! Real GPU probes for audit 07/08. No product source overlay and no timing claims.
use super::*;
use crate::{RenderPath, default_graph};
use module_engine_core::{
    LightKind, Material, Mesh, MetallicRoughness, RenderItem, SceneLight, SceneUpdate,
    identity_matrix,
};
use serde_json::{Value, json};
use std::{fs, path::Path};

fn save(path: &Path, frame: &Frame) {
    let mut encoder = png::Encoder::new(
        fs::File::create(path).unwrap(),
        frame.width as u32,
        frame.height as u32,
    );
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    encoder
        .write_header()
        .unwrap()
        .write_image_data(&frame.rgba)
        .unwrap();
}
fn item(explicit: bool, mirror: f32, material: Material, repeat: f32) -> RenderItem {
    let mut model = identity_matrix();
    model[0][0] = mirror;
    RenderItem {
        id: 1,
        mesh: Mesh {
            vertices: vec![[-1., -1., 0.], [1., -1., 0.], [1., 1., 0.], [-1., 1., 0.]],
            triangles: vec![[0, 1, 2], [0, 2, 3]],
            normals: if explicit {
                vec![[0., 0., 1.]; 4]
            } else {
                vec![]
            },
            texcoords: vec![[0., 0.], [repeat, 0.], [repeat, repeat], [0., repeat]],
            ..Default::default()
        },
        model,
        color: [255; 4],
        material,
    }
}
fn scene(item: RenderItem) -> SceneSnapshot {
    SceneSnapshot {
        items: vec![item],
        lights: vec![SceneLight {
            id: 2,
            kind: LightKind::Directional,
            position: [0., 0., 3.],
            direction: [0., 0., -1.],
            color: [1.; 3],
            intensity: 3.,
            range: 10.,
            inner_angle_cos: 0.9,
            outer_angle_cos: 0.8,
            shadows: None,
        }],
        ..Default::default()
    }
}
fn draw(
    renderer: &mut VulkanRenderer,
    scene: &SceneSnapshot,
    path: RenderPath,
    route: &str,
) -> (Frame, Value) {
    let camera = Camera {
        yaw: 0.,
        pitch: 0.,
        distance: 3.,
        target: [0.; 3],
    };
    let graph = default_graph(path);
    let mut retained = ResidentScene::default();
    retained
        .apply(SceneUpdate::Reset {
            revision: 0,
            snapshot: scene.clone(),
        })
        .unwrap();
    let blend = scene.items.iter().any(|item| {
        item.material
            .pbr
            .as_ref()
            .is_some_and(|p| p.alpha_mode == module_engine_core::AlphaMode::Blend)
    });
    renderer.set_frame_profiling(route == "resident" && blend);
    let frame = renderer
        .render_scene(
            if route == "resident" {
                SceneInput::Retained(&mut retained)
            } else {
                SceneInput::Snapshot(scene)
            },
            camera,
            128,
            128,
            &graph,
            &BTreeMap::new(),
            &RenderOverrides::default(),
        )
        .unwrap();
    let work = renderer.last_frame_work().unwrap();
    let blend_pass_executed = if route == "resident" && blend {
        let gpu = frame
            .timings
            .as_ref()
            .and_then(|timings| timings.gpu.as_ref());
        let executed = matches!(gpu, Some(module_engine_core::GpuTimings::Available {passes,..}) if passes.iter().any(|pass| pass.id.ends_with(".blend") && !pass.bypassed));
        assert!(executed, "No completed GPU Blend pass witness: {gpu:?}");
        true
    } else {
        assert_eq!(work.resident_scene, route == "resident");
        false
    };
    if route == "atlas" {
        assert_eq!(work.material_images, 0);
    } else {
        assert!(renderer.material_layout.is_some());
    }
    let mut evidence = serde_json::to_value(work).unwrap();
    evidence["blend_pass_executed"] = json!(blend_pass_executed);
    (frame, evidence)
}
fn renderer(route: &str) -> VulkanRenderer {
    let mut renderer = VulkanRenderer::new().unwrap();
    assert!(
        renderer.device_name().contains("RTX 4080 SUPER"),
        "actual adapter: {}",
        renderer.device_name()
    );
    assert!(
        renderer.capabilities.resident_scene && renderer.capabilities.material_block_compression
    );
    renderer.set_detailed_stats(true);
    renderer.set_scene_culling(SceneCulling::Off);
    if route != "resident" {
        renderer.capabilities.resident_scene = false;
    }
    if route == "atlas" {
        renderer.material_layout = None;
    }
    renderer
}
fn difference(a: &Frame, b: &Frame) -> Value {
    let changed = a
        .rgba
        .as_chunks::<4>()
        .0
        .iter()
        .zip(b.rgba.as_chunks::<4>().0.iter())
        .filter(|(x, y)| x != y)
        .count();
    let max = a
        .rgba
        .iter()
        .zip(&b.rgba)
        .map(|(&x, &y)| x.abs_diff(y))
        .max()
        .unwrap();
    let mid = (64 * 128 + 64) * 4;
    json!({"changed_pixels":changed,"max_channel_delta":max,"center_a":&a.rgba[mid..mid+4],"center_b":&b.rgba[mid..mid+4]})
}
#[test]
#[ignore = "requires physical reference GPU and serial Pueue slot"]
fn material_filtering_probe() {
    let output = std::env::var_os("ME_MATERIAL_FILTERING_OUT").expect("explicit isolated output");
    let output = Path::new(&output);
    fs::create_dir_all(output).unwrap();
    let mut normals = vec![];
    for route in ["resident", "indexed", "atlas"] {
        let mut renderer = renderer(route);
        for path in [RenderPath::Forward, RenderPath::Deferred] {
            for mirror in [1., -1.] {
                for basis in ["plain", "derived-tangent", "authored-tangent"] {
                    let mut surface = MetallicRoughness {
                        metallic: 0.,
                        roughness: 0.7,
                        ..Default::default()
                    };
                    if basis != "plain" {
                        surface.normal_texture = Some(Arc::new(module_engine_core::TextureImage {
                            width: 1,
                            height: 1,
                            rgba8: vec![210, 160, 220, 255],
                            blocks: None,
                        }));
                    }
                    let material = Material {
                        pbr: Some(surface),
                        ..Default::default()
                    };
                    let mut explicit = item(true, mirror, material.clone(), 1.);
                    let mut implicit = item(false, mirror, material, 1.);
                    if basis == "authored-tangent" {
                        explicit.mesh.tangents = vec![[1., 0., 0., 1.]; 4];
                        implicit.mesh.tangents = explicit.mesh.tangents.clone();
                    }
                    let (a, wa) = draw(&mut renderer, &scene(explicit), path, route);
                    let (b, wb) = draw(&mut renderer, &scene(implicit), path, route);
                    assert!(a.stats.shaded_pixels > 100, "explicit face disappeared");
                    assert!(b.stats.shaded_pixels > 100, "fallback face disappeared");
                    assert_eq!(
                        a.rgba, b.rgba,
                        "generated normal differs from authored flat normal: {route} {path:?} mirror={mirror} {basis}"
                    );
                    let name = format!("normal-{route}-{path:?}-{mirror}-{basis}");
                    save(&output.join(format!("{name}-explicit.png")), &a);
                    save(&output.join(format!("{name}-fallback.png")), &b);
                    normals.push(json!({"basis":basis,"adapter":renderer.device_name(),"route":route,"path":format!("{path:?}"),"mirror":mirror,"difference":difference(&a,&b),"explicit_work":wa,"fallback_work":wb}));
                }
            }
        }
    }
    let mut backfaces = vec![];
    for route in ["resident", "indexed", "atlas"] {
        let mut renderer = renderer(route);
        for path in [RenderPath::Forward, RenderPath::Deferred] {
            for mirror in [1., -1.] {
                let material = Material {
                    pbr: Some(MetallicRoughness {
                        metallic: 0.,
                        roughness: 0.7,
                        ..Default::default()
                    }),
                    ..Default::default()
                };
                let (front, _) = draw(
                    &mut renderer,
                    &scene(item(true, mirror, material.clone(), 1.)),
                    path,
                    route,
                );
                let mut reversed = item(true, mirror, material, 1.);
                for triangle in &mut reversed.mesh.triangles {
                    triangle.swap(1, 2);
                }
                reversed.mesh.normals = vec![[0., 0., -1.]; 4];
                let (culled, _) = draw(&mut renderer, &scene(reversed.clone()), path, route);
                assert_eq!(
                    culled.stats.shaded_pixels, 0,
                    "single-sided backface visible {route} {path:?} {mirror}"
                );
                reversed.material.pbr.as_mut().unwrap().double_sided = true;
                let (explicit, work) = draw(&mut renderer, &scene(reversed.clone()), path, route);
                reversed.mesh.normals.clear();
                let (implicit, _) = draw(&mut renderer, &scene(reversed), path, route);
                assert!(explicit.stats.shaded_pixels > 100);
                assert_eq!(
                    explicit.rgba, implicit.rgba,
                    "double-sided implicit normal gets double sign {route} {path:?} {mirror}"
                );
                assert_eq!(
                    front.rgba, explicit.rgba,
                    "backface flip differs from front illumination {route} {path:?} {mirror}"
                );
                let name = format!("backface-{route}-{path:?}-{mirror}");
                save(&output.join(format!("{name}-explicit.png")), &explicit);
                save(&output.join(format!("{name}-implicit.png")), &implicit);
                save(&output.join(format!("{name}-culled.png")), &culled);
                backfaces.push(json!({"route":route,"path":format!("{path:?}"),"mirror":mirror,"single_sided_shaded":culled.stats.shaded_pixels,"double_sided_shaded":explicit.stats.shaded_pixels,"explicit_vs_implicit":difference(&explicit,&implicit),"front_vs_back":difference(&front,&explicit),"work":work}));
            }
        }
    }
    fs::write(
        output.join("backface-report.json"),
        serde_json::to_vec_pretty(&backfaces).unwrap(),
    )
    .unwrap();
    fs::write(output.join("normal-report.json"),serde_json::to_vec_pretty(&json!({"scope":"offscreen GPU with CPU readback; no presentation/FPS", "pairs":normals})).unwrap()).unwrap();
}

#[test]
#[ignore = "requires physical reference GPU and serial Pueue slot"]
fn material_filtering_mip_probe() {
    let output = std::env::var_os("ME_MATERIAL_FILTERING_OUT").expect("explicit isolated output");
    let output = Path::new(&output).join("mips");
    fs::create_dir_all(&output).unwrap();
    let mut results = vec![];
    let mut compression = vec![];
    for role in ["blend", "mask", "opaque", "normal"] {
        let fixture = output.join(role);
        fs::create_dir_all(&fixture).unwrap();
        let mut pixels = vec![];
        for y in 0..64 {
            for x in 0..64 {
                let quadrant = (x % 2) + 2 * (y % 2);
                let rgba = if role == "normal" {
                    [
                        [242, 128, 184, 255],
                        [242, 128, 184, 255],
                        [242, 128, 184, 255],
                        [13, 128, 184, 255],
                    ][quadrant]
                } else {
                    [
                        [255, 0, 0, 255],
                        [0, 0, 255, 0],
                        [255, 0, 0, 255],
                        [0, 255, 0, 128],
                    ][quadrant]
                };
                pixels.extend(rgba);
            }
        }
        let file = fs::File::create(fixture.join("input.png")).unwrap();
        let mut encoder = png::Encoder::new(file, 64, 64);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        encoder
            .write_header()
            .unwrap()
            .write_image_data(&pixels)
            .unwrap();
        let data = if role == "normal" {
            json!({"schema_version":1,"normal_texture":"input.png","base_color":[0.5,0.5,0.5,1.0],"roughness":0.7,"metallic":0.0})
        } else {
            json!({"schema_version":1,"base_color_texture":"input.png","alpha_mode":match role {"blend"=>"blend","mask"=>"mask",_=>"opaque"},"emissive":[0.2,0.2,0.2],"roughness":0.7,"metallic":0.0})
        };
        let data = serde_json::to_vec(&data).unwrap();
        fs::write(fixture.join("material.json"), &data).unwrap();
        let mut library = module_engine_content::ContentLibrary::new(&fixture).unwrap();
        let rgba = library.preview_material(&data).unwrap();
        library.bake_material_asset(&data).unwrap();
        library.invalidate();
        let bc = library.preview_material(&data).unwrap();
        let selected = |m: &Material| {
            if role == "normal" {
                m.pbr
                    .as_ref()
                    .unwrap()
                    .normal_texture
                    .as_ref()
                    .unwrap()
                    .blocks
                    .is_some()
            } else {
                m.base_color_texture.as_ref().unwrap().blocks.is_some()
            }
        };
        assert!(!selected(&rgba));
        assert!(selected(&bc));
        // Independent analytic 2x2 controls. All semantic mips after the first are
        // uniform for this repeated input. These literals do not call the filter.
        let expected = match role {
            "normal" => [219, 128, 217, 255],
            "opaque" => [188, 137, 137, 255],
            _ => [231, 124, 0, 160],
        };
        let mut oracle = rgba.clone();
        replace_map(
            &mut oracle,
            role,
            module_engine_core::TextureImage {
                width: 1,
                height: 1,
                rgba8: expected.to_vec(),
                blocks: None,
            },
        );

        for route in ["resident", "indexed"] {
            let mut renderer = renderer(route);
            for path in [RenderPath::Forward, RenderPath::Deferred] {
                for level in [1usize, 2, 4, 6] {
                    let source = if role == "normal" {
                        bc.pbr.as_ref().unwrap().normal_texture.as_ref().unwrap()
                    } else {
                        bc.base_color_texture.as_ref().unwrap()
                    };
                    let offset = module_engine_core::texture_mip_extents(64, 64)
                        .take(level)
                        .map(|[w, h]| module_engine_core::texture_block_mip_bytes(w, h) as usize)
                        .sum::<usize>();
                    let [w, h] = module_engine_core::texture_mip_extents(64, 64)
                        .nth(level)
                        .unwrap();
                    let mut decoded_control = bc.clone();
                    replace_map(
                        &mut decoded_control,
                        role,
                        module_engine_core::TextureImage {
                            width: w,
                            height: h,
                            rgba8: expected.repeat((w * h) as usize),
                            blocks: Some(module_engine_core::TextureBlockChain {
                                encoding: source.blocks.as_ref().unwrap().encoding,
                                bytes: source.blocks.as_ref().unwrap().bytes[offset..].to_vec(),
                            }),
                        },
                    );
                    let (decoded, work) = draw(
                        &mut renderer,
                        &scene(item(true, 1., decoded_control, 1.)),
                        path,
                        route,
                    );
                    let (reference, _) = draw(
                        &mut renderer,
                        &scene(item(true, 1., oracle.clone(), 1.)),
                        path,
                        route,
                    );
                    let name = format!("decode-{route}-{path:?}-level{level}");
                    save(&fixture.join(format!("{name}-bc.png")), &decoded);
                    save(&fixture.join(format!("{name}-analytic.png")), &reference);
                    compression.push(json!({"role":role,"route":route,"path":format!("{path:?}"),"source_mip":level,"extent":[w,h],"analytic_rgba":expected,"bc_decode_residual":difference(&decoded,&reference),"actual_work":work}));
                }
                for repeat in [1., 4., 16.] {
                    let (a, wa) = draw(
                        &mut renderer,
                        &scene(item(true, 1., rgba.clone(), repeat)),
                        path,
                        route,
                    );
                    let (b, wb) = draw(
                        &mut renderer,
                        &scene(item(true, 1., bc.clone(), repeat)),
                        path,
                        route,
                    );
                    let name = format!("{route}-{path:?}-{repeat}");
                    save(&fixture.join(format!("{name}-rgba.png")), &a);
                    save(&fixture.join(format!("{name}-bc.png")), &b);
                    let oracle_difference = if repeat >= 4. {
                        let (reference, _) = draw(
                            &mut renderer,
                            &scene(item(true, 1., oracle.clone(), repeat)),
                            path,
                            route,
                        );
                        let delta = difference(&a, &reference);
                        assert_eq!(
                            a.rgba, reference.rgba,
                            "semantic RGBA mip differs from analytic control: {role} {route} {path:?} UV={repeat}"
                        );
                        Some(delta)
                    } else {
                        None
                    };
                    results.push(json!({"role":role,"adapter":renderer.device_name(),"route":route,"path":format!("{path:?}"),"uv_repeats":repeat,"difference":difference(&a,&b),"rgba_vs_analytic_mip":oracle_difference,"rgba_work":wa,"bc_work":wb}));
                }
            }
        }
    }
    fs::write(
        output.join("compression-only.json"),
        serde_json::to_vec_pretty(&compression).unwrap(),
    )
    .unwrap();
    fs::write(
        output.join("report.json"),
        serde_json::to_vec_pretty(&results).unwrap(),
    )
    .unwrap();
}

fn replace_map(material: &mut Material, role: &str, texture: module_engine_core::TextureImage) {
    let texture = Arc::new(texture);
    if role == "normal" {
        material.pbr.as_mut().unwrap().normal_texture = Some(texture);
    } else {
        material.base_color_texture = Some(texture);
    }
}
