//! Opt-in rigid-object history diagnostic. No performance acceptance.
use module_engine_core::{
    CAMERA_PROJECTION, Camera, Frame, Mesh, RenderItem, RenderOverrides, SceneChange,
    SceneChangeKind, SceneSnapshot, SceneUpdate, Transform,
};
use module_engine_vulkan::{
    RenderPath, ResidentScene, SceneCulling, SceneInput, VulkanRenderer, temporal_graph,
};
use serde_json::json;
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    fs,
    io::{BufWriter, Write},
    path::Path,
};
const W: usize = 640;
const H: usize = 360;
const ACTOR: u64 = 9001;
const STEPS: usize = 64;
fn x(frame: usize) -> f32 {
    match frame {
        0..=7 => -1.8,
        8..=19 => -1.8 + (frame - 7) as f32 * 0.15,
        20..=31 => 0.,
        32..=43 => (frame - 31) as f32 * 0.15,
        44..=51 => 1.8,
        _ => 1.8 - (frame - 51) as f32 * 0.3,
    }
}
fn phase(frame: usize) -> &'static str {
    match frame {
        0..=7 => "visible-left",
        8..=19 => "enter-screen",
        20..=31 => "fully-hidden",
        32..=43 => "exit-screen",
        44..=51 => "visible-right",
        _ => "return-behind-screen",
    }
}
fn item(id: u64, at: [f32; 3], scale: [f32; 3], color: [u8; 4]) -> RenderItem {
    RenderItem {
        id,
        mesh: Mesh::cube(),
        model: Transform {
            translation: at,
            scale,
            ..Default::default()
        }
        .matrix(),
        color,
        material: Default::default(),
    }
}
fn actor(frame: usize) -> RenderItem {
    item(ACTOR, [x(frame), 0., 0.], [0.25; 3], [250, 30, 10, 255])
}
fn snapshot(frame: usize, present: bool) -> SceneSnapshot {
    let mut items = vec![
        item(1, [0., -1.2, 0.], [3., 0.1, 2.], [60, 70, 80, 255]),
        item(9000, [0., 0., 1.], [0.65, 1., 0.08], [180, 180, 180, 255]),
    ];
    if present {
        items.push(actor(frame));
    }
    SceneSnapshot {
        items,
        time: frame as f32 / 60.,
        ..Default::default()
    }
}
fn roi(frame: usize) -> [usize; 4] {
    let focal = H as f32 / (2. * (CAMERA_PROJECTION.vertical_fov_degrees.to_radians() * 0.5).tan());
    let (mut lo, mut hi) = ([f32::INFINITY; 2], [f32::NEG_INFINITY; 2]);
    for dx in [-0.25, 0.25] {
        for dy in [-0.25, 0.25] {
            for dz in [-0.25, 0.25] {
                let z = 8. - dz;
                let p = [
                    W as f32 * 0.5 + (x(frame) + dx) * focal / z,
                    H as f32 * 0.5 - dy * focal / z,
                ];
                for axis in 0..2 {
                    lo[axis] = lo[axis].min(p[axis]);
                    hi[axis] = hi[axis].max(p[axis]);
                }
            }
        }
    }
    [
        (lo[0].floor() - 2.).max(0.) as usize,
        (lo[1].floor() - 2.).max(0.) as usize,
        (hi[0].ceil() + 2.).min(W as f32) as usize,
        (hi[1].ceil() + 2.).min(H as f32) as usize,
    ]
}
fn png(path: &Path, frame: &Frame) -> Result<(), String> {
    let file = fs::File::create(path).map_err(|e| e.to_string())?;
    let mut encoder = png::Encoder::new(BufWriter::new(file), W as u32, H as u32);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    encoder
        .write_header()
        .map_err(|e| e.to_string())?
        .write_image_data(&frame.rgba)
        .map_err(|e| e.to_string())
}
struct Track {
    name: &'static str,
    present: bool,
    temporal: bool,
    renderer: VulkanRenderer,
    scene: ResidentScene,
}
fn main() -> Result<(), String> {
    let output = std::env::args_os()
        .nth(1)
        .ok_or("motion_probe <new-output>")?;
    let output = Path::new(&output);
    fs::create_dir(output).map_err(|e| e.to_string())?;
    let mut log =
        BufWriter::new(fs::File::create(output.join("frames.jsonl")).map_err(|e| e.to_string())?);
    for path in [RenderPath::Forward, RenderPath::Deferred] {
        let mut tracks = Vec::new();
        for (name, present, temporal) in [
            ("history-actor", true, true),
            ("history-empty", false, true),
            ("fresh-actor", true, false),
            ("fresh-empty", false, false),
        ] {
            let mut renderer = VulkanRenderer::new().map_err(|e| e.to_string())?;
            if !renderer.device_name().contains("RTX 4080 SUPER") {
                return Err("Physical reference GPU required".into());
            }
            renderer.set_scene_culling(SceneCulling::Frustum);
            renderer.set_culling_stats(true);
            renderer.set_detailed_stats(false);
            renderer.set_frame_profiling(true);
            let mut scene = ResidentScene::default();
            scene.apply(SceneUpdate::Reset {
                revision: 0,
                snapshot: snapshot(0, present),
            })?;
            tracks.push(Track {
                name,
                present,
                temporal,
                renderer,
                scene,
            });
        }
        let camera = Camera {
            yaw: 0.,
            pitch: 0.,
            distance: 8.,
            target: [0.; 3],
        };
        let graph = temporal_graph(path);
        let mut visited = vec![false; W * H];
        let mut fresh_empty_hash = None;
        for frame in 0..STEPS {
            let mut images = Vec::new();
            for track in &mut tracks {
                if frame > 0 {
                    let current = actor(frame);
                    let changes = if track.present {
                        vec![SceneChange {
                            id: ACTOR,
                            kind: SceneChangeKind::Edited {
                                moved: true,
                                material_changed: false,
                                mesh_changed: false,
                            },
                            items: std::slice::from_ref(&current),
                        }]
                    } else {
                        Vec::new()
                    };
                    track.scene.apply(SceneUpdate::Delta {
                        base: frame as u64 - 1,
                        revision: frame as u64,
                        time: frame as f32 / 60.,
                        lights: &[],
                        environment: None,
                        changes: &changes,
                    })?;
                }
                let actual = track.scene.snapshot()?;
                let scene_ids = actual.items.iter().map(|i| i.id).collect::<Vec<_>>();
                let actual_actor_model =
                    actual.items.iter().find(|i| i.id == ACTOR).map(|i| i.model);
                if actual_actor_model != track.present.then(|| actor(frame).model) {
                    return Err("Selected actor identity/root differs from accepted scene".into());
                }
                let enabled = track.temporal && frame != 48;
                let overrides = RenderOverrides {
                    enabled: BTreeMap::from([
                        ("ao".into(), false),
                        ("aa".into(), false),
                        ("taa".into(), enabled),
                    ]),
                    ..Default::default()
                };
                eprintln!(
                    "ME_MOTION_STAGE {}",
                    json!({"path":format!("{path:?}"),"track":track.name,"frame":frame,"taa":enabled})
                );
                let image = track
                    .renderer
                    .render_scene(
                        SceneInput::Retained(&mut track.scene),
                        camera,
                        W,
                        H,
                        &graph,
                        &BTreeMap::new(),
                        &overrides,
                    )
                    .map_err(|e| e.to_string())?;
                if image.rgba.len() != W * H * 4 {
                    return Err("Incomplete frame".into());
                }
                let name = format!("{path:?}-{}-{frame:02}.png", track.name);
                png(&output.join(&name), &image)?;
                let hash = format!("{:x}", Sha256::digest(&image.rgba));
                if track.name == "fresh-empty" {
                    if fresh_empty_hash.as_ref().is_some_and(|old| old != &hash) {
                        return Err("Static negative control changed".into());
                    }
                    fresh_empty_hash = Some(hash.clone());
                }
                let row = json!({"kind":"frame","path":format!("{path:?}"),"track":track.name,"frame":frame,"phase":phase(frame),"actor_id":ACTOR,"present":track.present,"actor_model":actual_actor_model,"scene_ids":scene_ids,"camera":camera,"roi":roi(frame),"taa":enabled,"reset_bypass":frame==48,"expected_fresh_after_reset":frame==49&&track.temporal,"size":[W,H],"ao_enabled":false,"rgba_sha256":hash,"png":name,"device":track.renderer.device_name(),"work":track.renderer.last_frame_work()});
                serde_json::to_writer(&mut log, &row).map_err(|e| e.to_string())?;
                writeln!(&mut log).map_err(|e| e.to_string())?;
                images.push(image);
            }
            let area = roi(frame);
            let (mut footprint, mut outside, mut trace) = (0, 0, 0);
            for pixel in 0..W * H {
                let range = pixel * 4..pixel * 4 + 4;
                let current = images[2].rgba[range.clone()] != images[3].rgba[range.clone()];
                if current {
                    footprint += 1;
                    visited[pixel] = true;
                    let (px, py) = (pixel % W, pixel / W);
                    if px < area[0] || px >= area[2] || py < area[1] || py >= area[3] {
                        outside += 1;
                    }
                }
                if visited[pixel]
                    && !current
                    && images[0].rgba[range.clone()] != images[1].rgba[range]
                {
                    trace += 1;
                }
            }
            if outside != 0 {
                return Err(format!(
                    "Fresh object difference outside projected ROI: {frame}/{outside}"
                ));
            }
            if (20..=31).contains(&frame) && footprint != 0 {
                return Err(format!("Object not fully hidden: {frame}/{footprint}"));
            }
            if matches!(frame,0..=7|44..=51|63) && footprint == 0 {
                return Err(format!("Visible object has no footprint: {frame}"));
            }
            serde_json::to_writer(&mut log,&json!({"kind":"region","path":format!("{path:?}"),"frame":frame,"phase":phase(frame),"fresh_footprint_pixels":footprint,"outside_projected_roi":outside,"history_difference_in_vacated_footprint":trace,"interpretation":"diagnostic counterfactual difference, not an inferred ghost tolerance"})).map_err(|e|e.to_string())?;
            writeln!(&mut log).map_err(|e| e.to_string())?;
        }
        log.flush().map_err(|e| e.to_string())?;
    }
    writeln!(
        &mut log,
        "{{\"kind\":\"complete\",\"frames\":64,\"paths\":2,\"tracks\":4}}"
    )
    .map_err(|e| e.to_string())?;
    Ok(())
}
