//! MF-0.3 advances a real S2 GameHost tick before every offscreen frame.
use crate::game_host;
use module_engine_core::{Camera, GameInput};
use module_engine_project::{hash_bytes, hash_file};
use serde_json::json;
use std::{fs, path::Path, time::Instant};

pub(super) const MODEL: &str = "assets/models/Fox.glb";
const MODEL_SHA256: &str = "d97044e701822bac5a62696459b27d7b375aada5de8574ed4362edbba94771f7";
const ENEMIES: usize = 20;
pub(super) const WARMUP: usize = 150;
pub(super) const FRAMES: usize = 240;
pub(super) const WIDTH: usize = 960;
pub(super) const HEIGHT: usize = 540;

pub(super) struct Fixture {
    pub output: std::path::PathBuf,
    pub backend: std::path::PathBuf,
    pub document: module_engine_core::GraphDocument,
    pub enemies: Vec<u64>,
}

pub(super) fn prepare(output: &Path) -> Result<Fixture, String> {
    prepare_with_count(output, ENEMIES)
}

fn prepare_with_count(output: &Path, count: usize) -> Result<Fixture, String> {
    fs::create_dir(output).map_err(|error| error.to_string())?;
    let output = output.canonicalize().map_err(|error| error.to_string())?;
    let backend = module_engine_vulkan::resource_root();
    if hash_file(&backend.join(MODEL))? != MODEL_SHA256 {
        return Err("The S2 workload requires the pinned Khronos Fox GLB".into());
    }
    let model = output.join(MODEL);
    fs::create_dir_all(model.parent().unwrap()).map_err(|error| error.to_string())?;
    fs::copy(backend.join(MODEL), &model).map_err(|error| error.to_string())?;
    let crystal = "assets/models/demo_crystal.glb";
    fs::copy(backend.join(crystal), output.join(crystal)).map_err(|error| error.to_string())?;
    let audio = "assets/audio";
    fs::create_dir(output.join(audio)).map_err(|error| error.to_string())?;
    for entry in fs::read_dir(backend.join(audio)).map_err(|error| error.to_string())? {
        let entry = entry.map_err(|error| error.to_string())?;
        fs::copy(entry.path(), output.join(audio).join(entry.file_name()))
            .map_err(|error| error.to_string())?;
    }

    let mut document = game_host::demo_document();
    let game = document.game.as_mut().ok_or("S2 has no game")?;
    let scene = game
        .scenes
        .get_mut(&game.entry_scene)
        .ok_or("S2 has no entry scene")?;
    // Keep the idle player alive for the whole measured run, as in the ARPG tick trial.
    let player = scene
        .objects
        .iter_mut()
        .find(|object| object.components.contains_key("player"))
        .ok_or("S2 has no player")?;
    player
        .components
        .insert("health".into(), json!({"maximum": 5000., "current": 5000.}));
    let mut enemies = Vec::new();
    for object in &mut scene.objects {
        if object.prefab.as_deref() == Some("small-monster") {
            object.object.transform.scale = [0.012; 3];
            object
                .components
                .insert("mesh".into(), json!({"path": MODEL}));
            enemies.push(object.object.id);
        }
    }
    if enemies.len() != ENEMIES {
        return Err(format!(
            "S2 expected {ENEMIES} enemies, got {}",
            enemies.len()
        ));
    }
    if count > ENEMIES {
        let prototype = scene
            .objects
            .iter()
            .find(|object| object.object.id == enemies[0])
            .ok_or("S2 has no animated enemy to extend the fixture")?
            .clone();
        let first_id = scene
            .objects
            .iter()
            .map(|object| object.object.id)
            .max()
            .unwrap()
            + 1;
        for index in 0..count - ENEMIES {
            let mut enemy = prototype.clone();
            enemy.object.id = first_id + index as u64;
            enemy.object.transform.translation = [
                -6.5 + (index % 10) as f32 * 1.44,
                0.,
                -6.5 + (index / 10) as f32 * 4.9,
            ];
            enemies.push(enemy.object.id);
            scene.objects.push(enemy);
        }
    }
    Ok(Fixture {
        output,
        backend,
        document,
        enemies,
    })
}

pub(crate) fn run(output: &Path) -> Result<(), String> {
    run_offscreen(output, ENEMIES, false)
}

#[cfg(feature = "mf-hot-path-probe")]
pub(crate) fn run_load(output: &Path, count: &str, mode: &str) -> Result<(), String> {
    let count = match count {
        "20" => 20,
        "50" => 50,
        _ => return Err("Provide an animated enemy count of 20 or 50".into()),
    };
    match mode {
        "offscreen" => run_offscreen(output, count, true),
        "window" => {
            let fixture = prepare_with_count(output, count)?;
            let bytes = serde_json::to_vec_pretty(&fixture.document).map_err(|e| e.to_string())?;
            fs::write(fixture.output.join("fixture.json"), bytes).map_err(|e| e.to_string())?;
            let host = module_engine_player::ui::prepare_host(|| new_host(&fixture, true))?;
            module_engine_player::ui::run_benchmark_with_pacing(host, &fixture.output, true)
        }
        _ => Err("Provide offscreen or window".into()),
    }
}

fn new_host(fixture: &Fixture, mute_audio: bool) -> Result<module_engine_host::GameHost, String> {
    let world = game_host::world_kind(&fixture.document)?;
    #[cfg(not(feature = "mf-hot-path-probe"))]
    debug_assert!(!mute_audio);
    #[cfg(feature = "mf-hot-path-probe")]
    module_engine_core::hot_path_probe::set_mute_audio(mute_audio);
    let host = game_host::new_at(
        fixture.document.clone(),
        &fixture.output,
        &fixture.backend,
        Some(&fixture.backend),
        world,
    );
    #[cfg(feature = "mf-hot-path-probe")]
    module_engine_core::hot_path_probe::set_mute_audio(false);
    host
}

fn run_offscreen(output: &Path, count: usize, extended: bool) -> Result<(), String> {
    let fixture = if count == ENEMIES {
        prepare(output)?
    } else {
        prepare_with_count(output, count)?
    };
    let output = &fixture.output;
    let bytes = serde_json::to_vec_pretty(&fixture.document).map_err(|error| error.to_string())?;
    fs::write(output.join("fixture.json"), &bytes).map_err(|error| error.to_string())?;

    let camera = Camera {
        distance: 22.,
        pitch: 0.64,
        ..Camera::default()
    };
    let mut runs = Vec::new();
    let before_validation = module_engine_vulkan::validation_error_count();
    for series in 0..3 {
        let mut host = new_host(&fixture, extended)?;
        if !extended {
            host.set_services_enabled(false);
        }
        host.set_frame_profiling(true);
        let mut samples = Vec::with_capacity(FRAMES);
        for frame_index in 0..WARMUP + FRAMES {
            let before = host.renderer_performance();
            host.content.animation_work = Some(Default::default());
            let started = Instant::now();
            let ticks = host.step(1. / 60., &GameInput::default())?;
            host.camera = camera;
            let frame = host.render(WIDTH, HEIGHT)?;
            let frame_ms = started.elapsed().as_secs_f64() * 1000.;
            let work = host.content.animation_work.take().unwrap();
            let after = host.renderer_performance();
            if ticks != 1 || work.sampled_objects != count || !frame.is_valid() {
                return Err(format!(
                    "S2 at frame {frame_index} must advance one tick and animate {count} enemies: {ticks} ticks, {work:?}, diagnostics {}",
                    host.game_diagnostics()
                ));
            }
            if frame_index >= WARMUP {
                let mesh = after.mesh_upload_bytes - before.mesh_upload_bytes;
                let instances = after.instance_upload_bytes - before.instance_upload_bytes;
                let materials = after.material_row_upload_bytes - before.material_row_upload_bytes;
                let mut sample = json!({
                    "frame_ms": frame_ms,
                    "enrich_animated_items_ns": work.enrich_ns,
                    "sampled_objects": work.sampled_objects,
                    "expanded_full_snapshots": work.expanded_renders,
                    "mesh_upload_bytes": mesh,
                    "instance_upload_bytes": instances,
                    "material_row_upload_bytes": materials,
                    "retained_upload_bytes": if work.expanded_renders == 0 { mesh + instances + materials } else { 0 },
                });
                if extended {
                    sample["timings"] = json!(frame.timings);
                }
                samples.push(sample);
            }
            if extended && series == 0 && matches!(frame_index, 30 | 90 | 389) {
                crate::write_png(&output.join(format!("frame-{frame_index}.png")), &frame)?;
            }
        }
        if extended {
            let end = host.game_diagnostics();
            if end["status"] != "Playing" || end["active_enemies"].as_u64() != Some(count as u64) {
                return Err(format!("S2 did not sustain {count} enemies: {end}"));
            }
        }
        runs.push(json!({"adapter":host.device,"samples":samples}));
    }
    if before_validation != module_engine_vulkan::validation_error_count() {
        return Err("Vulkan validation reported errors".into());
    }
    fs::write(
        output.join("load.json"),
        serde_json::to_vec_pretty(&json!({
            "fixture_sha256": hash_bytes(&bytes),
            "model_sha256": MODEL_SHA256,
            "enemy_ids": fixture.enemies,
            "resolution": [WIDTH, HEIGHT],
            "camera": camera,
            "warmup_frames": WARMUP,
            "measured_frames_per_run": FRAMES,
            "timestep_seconds": 1.0 / 60.0,
            "runs": runs,
        }))
        .map_err(|error| error.to_string())?,
    )
    .map_err(|error| error.to_string())
}
