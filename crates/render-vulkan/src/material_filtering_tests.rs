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
    let blend = scene.items.iter().any(|item| {
        item.material
            .pbr
            .as_ref()
            .is_some_and(|p| p.alpha_mode == module_engine_core::AlphaMode::Blend)
    });
    assert_eq!(work.resident_scene, route == "resident" && !blend);
    if route == "atlas" {
        assert_eq!(work.material_images, 0);
    } else {
        assert!(renderer.material_layout.is_some());
    }
    (frame, serde_json::to_value(work).unwrap())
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
        .chunks_exact(4)
        .zip(b.rgba.chunks_exact(4))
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
                let material = Material {
                    pbr: Some(MetallicRoughness {
                        metallic: 0.,
                        roughness: 0.7,
                        ..Default::default()
                    }),
                    ..Default::default()
                };
                let (a, wa) = draw(
                    &mut renderer,
                    &scene(item(true, mirror, material.clone(), 1.)),
                    path,
                    route,
                );
                let (b, wb) = draw(
                    &mut renderer,
                    &scene(item(false, mirror, material, 1.)),
                    path,
                    route,
                );
                assert!(a.stats.shaded_pixels > 100, "explicit face disappeared");
                assert!(b.stats.shaded_pixels > 100, "fallback face disappeared");
                let name = format!("normal-{route}-{path:?}-{mirror}");
                save(&output.join(format!("{name}-explicit.png")), &a);
                save(&output.join(format!("{name}-fallback.png")), &b);
                normals.push(json!({"adapter":renderer.device_name(),"route":route,"path":format!("{path:?}"),"mirror":mirror,"difference":difference(&a,&b),"explicit_work":wa,"fallback_work":wb}));
            }
        }
    }
    fs::write(output.join("normal-report.json"),serde_json::to_vec_pretty(&json!({"scope":"offscreen GPU with CPU readback; no presentation/FPS", "pairs":normals})).unwrap()).unwrap();
}

#[test]
#[ignore = "requires physical reference GPU and serial Pueue slot"]
fn material_filtering_mip_probe() {
    let output = std::env::var_os("ME_MATERIAL_FILTERING_OUT").expect("explicit isolated output");
    let output = Path::new(&output).join("mips");
    fs::create_dir_all(&output).unwrap();
    let mut results = vec![];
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
        for route in ["resident", "indexed"] {
            let mut renderer = renderer(route);
            for path in [RenderPath::Forward, RenderPath::Deferred] {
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
                    results.push(json!({"role":role,"adapter":renderer.device_name(),"route":route,"path":format!("{path:?}"),"uv_repeats":repeat,"difference":difference(&a,&b),"rgba_work":wa,"bc_work":wb}));
                }
            }
        }
    }
    fs::write(
        output.join("report.json"),
        serde_json::to_vec_pretty(&results).unwrap(),
    )
    .unwrap();
}
