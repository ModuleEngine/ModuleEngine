//! Matched S2 hot-path probes using the MF-0.3 host and capture loop.
use crate::{animation_bench, game_host};
use module_engine_core::{
    Camera, GameInput,
    hot_path_probe::{Mode, Reading, Site, capture, set_mute_audio},
};
use module_engine_project::{hash_bytes, hash_file};
use serde::Serialize;
use serde_json::{Value, json};
use std::{collections::BTreeMap, fs, path::Path, time::Instant};

#[derive(Default, Serialize)]
struct Section {
    calls: u32,
    ns: u64,
    #[serde(skip_serializing_if = "is_zero")]
    payloads: u32,
}

#[derive(Serialize)]
struct Sample {
    tick_ns: u64,
    host_step_ns: u64,
    render_ns: u64,
    animation_enrich_ns: u64,
    sampled_objects: usize,
    tick: BTreeMap<Site, Section>,
    host_overhead: BTreeMap<Site, Section>,
    render: BTreeMap<Site, Section>,
}

#[derive(Clone, Copy, Serialize)]
#[serde(rename_all = "snake_case")]
enum Workload {
    Idle,
    Combat,
    AuthoredPose,
}

pub(crate) fn run(output: &Path, workload: &str, mode: &str) -> Result<(), String> {
    let workload = match workload {
        "idle" => Workload::Idle,
        "combat" => Workload::Combat,
        "authored_pose" => Workload::AuthoredPose,
        _ => return Err("Expected idle, combat or authored_pose".into()),
    };
    let mode = match mode {
        "off" => Mode::Off,
        "tare" => Mode::Tare,
        "timed" => Mode::Timed,
        _ => return Err("Expected off, tare or timed".into()),
    };
    let mut fixture = animation_bench::prepare(output)?;
    if matches!(workload, Workload::Combat) {
        let game = fixture.document.game.as_mut().ok_or("S2 has no game")?;
        let scene = game
            .scenes
            .get_mut(&game.entry_scene)
            .ok_or("No entry scene")?;
        for object in &mut scene.objects {
            if object.components.contains_key("player")
                || fixture.enemies.contains(&object.object.id)
            {
                object.components.insert(
                    "health".into(),
                    json!({"maximum": 10000., "current": 10000.}),
                );
            }
        }
    }
    if matches!(workload, Workload::AuthoredPose) {
        let game = fixture.document.game.as_mut().ok_or("S2 has no game")?;
        let scene = game
            .scenes
            .get_mut(&game.entry_scene)
            .ok_or("No entry scene")?;
        for object in &mut scene.objects {
            if fixture.enemies.contains(&object.object.id) {
                let mesh = object
                    .components
                    .get_mut("mesh")
                    .ok_or("Enemy has no mesh")?;
                mesh[module_engine_core::MESH_ANIMATION_KEY] = authored_pose();
            }
        }
    }
    let fixture_path = fixture.output.join("fixture.json");
    let bytes = serde_json::to_vec_pretty(&fixture.document).map_err(|error| error.to_string())?;
    fs::write(&fixture_path, &bytes).map_err(|error| error.to_string())?;
    let document = if matches!(workload, Workload::AuthoredPose) {
        serde_json::from_slice(&fs::read(&fixture_path).map_err(|error| error.to_string())?)
            .map_err(|error| error.to_string())?
    } else {
        fixture.document
    };
    let world = game_host::world_kind(&document)?;
    let before_validation = module_engine_vulkan::validation_error_count();
    set_mute_audio(true);
    let mut host = game_host::new_at(
        document,
        &fixture.output,
        &fixture.backend,
        Some(&fixture.backend),
        world,
    );
    set_mute_audio(false);
    let host = host.as_mut().map_err(|error| error.to_string())?;
    host.set_frame_profiling(true);
    let camera = Camera {
        distance: 22.,
        pitch: 0.64,
        ..Camera::default()
    };
    let mut samples = Vec::with_capacity(animation_bench::FRAMES);
    let mut events = BTreeMap::<String, usize>::new();
    let mut event_trace = Vec::with_capacity(animation_bench::FRAMES);
    let mut presentation_counts = BTreeMap::<&str, usize>::new();
    let mut pose_evidence = None;

    for frame in 0..animation_bench::WARMUP + animation_bench::FRAMES {
        let scored = frame >= animation_bench::WARMUP;
        let active = if scored { mode } else { Mode::Off };
        let input = match workload {
            Workload::Idle | Workload::AuthoredPose => GameInput::default(),
            Workload::Combat => combat_input(frame),
        };
        host.content.animation_work = Some(Default::default());
        let ((ticks, host_step_ns), step_sites) = capture(active, || {
            let started = Instant::now();
            let ticks = host.step(1. / 60., &input);
            (ticks, started.elapsed().as_nanos() as u64)
        });
        let tick_ms = host
            .session
            .take_profiled_ticks_ms()
            .ok_or("Missing fixed tick timing")?;
        host.camera = camera;
        let ((image, render_ns), render_sites) = capture(active, || {
            let started = Instant::now();
            let image = host.render(animation_bench::WIDTH, animation_bench::HEIGHT);
            (image, started.elapsed().as_nanos() as u64)
        });
        let work = host
            .content
            .animation_work
            .take()
            .ok_or("Missing animation telemetry")?;
        if ticks? != 1 || !image?.is_valid() || work.sampled_objects != fixture.enemies.len() {
            return Err(format!("Invalid S2 workload at frame {frame}: {work:?}"));
        }
        if !scored {
            if matches!(workload, Workload::AuthoredPose) && frame == 30 {
                pose_evidence = Some(verify_authored_pose(host, fixture.enemies[0])?);
            }
            continue;
        }
        let diagnostics = host.game_diagnostics();
        if diagnostics["status"].as_str() != Some("Playing")
            || diagnostics["active_enemies"].as_u64() != Some(fixture.enemies.len() as u64)
        {
            return Err(format!(
                "S2 gameplay did not stay active at frame {frame}: {diagnostics}"
            ));
        }
        for event in host.session.events() {
            *events.entry(event.name.clone()).or_default() += 1;
        }
        event_trace.push(host.session.events().to_vec());
        if work.expanded_renders > 0 {
            *presentation_counts.entry("expanded_frames").or_default() += 1;
        }
        let (tick, host_overhead) = step_sites
            .into_iter()
            .partition::<Vec<_>, _>(|site| site.in_tick);
        if render_sites.iter().any(|site| site.in_tick) {
            return Err("Render reported fixed-tick probes".into());
        }
        samples.push(Sample {
            tick_ns: (tick_ms * 1_000_000.).round() as u64,
            host_step_ns,
            render_ns,
            animation_enrich_ns: work.enrich_ns,
            sampled_objects: work.sampled_objects,
            tick: sum_sites(tick),
            host_overhead: sum_sites(host_overhead),
            render: sum_sites(render_sites),
        });
    }
    if module_engine_vulkan::validation_error_count() != before_validation {
        return Err("Vulkan validation reported errors".into());
    }
    if matches!(workload, Workload::Combat) && events.get("Hit").copied().unwrap_or_default() == 0 {
        return Err("Combat did not exercise hits".into());
    }
    let state = host.session.state();
    let world_rows = ["physics.rigid_body", "physics.collider", "physics.joint"]
        .into_iter()
        .map(|component| (component, state.world.entities_with(&[component]).len()))
        .collect::<BTreeMap<_, _>>();
    let report = json!({
        "workload": workload,
        "mode": mode,
        "fixture_sha256": hash_bytes(&bytes),
        "model_sha256": hash_file(&fixture.output.join(animation_bench::MODEL))?,
        "enemy_ids": fixture.enemies,
        "adapter": host.device,
        "timestep_hz": 60,
        "startup_warmup_frames": animation_bench::WARMUP,
        "resolution": [animation_bench::WIDTH, animation_bench::HEIGHT],
        "events": events,
        "event_trace_sha256": digest(event_trace)?,
        "state_sha256": digest(state)?,
        "system_states_sha256": digest(host.session.system_states())?,
        "rapier_rows_at_end": world_rows,
        "presentation": presentation_counts,
        "pose_evidence": pose_evidence,
        "samples": samples,
    });
    fs::write(
        fixture.output.join("probe.json"),
        serde_json::to_vec(&report).map_err(|error| error.to_string())?,
    )
    .map_err(|error| error.to_string())
}

const CLIP: usize = 2;
const SPEED: f64 = 1.35;

fn authored_pose() -> Value {
    json!({
        "solver": {"id": "animation.gltf", "version": 1},
        "settings": {"animation.gltf": {"clip": CLIP, "speed": SPEED}},
    })
}

fn verify_authored_pose(
    host: &mut module_engine_host::GameHost,
    owner: u64,
) -> Result<Value, String> {
    let binding = host
        .session
        .state()
        .world
        .component(owner, "mesh")
        .and_then(|mesh| mesh.get(module_engine_core::MESH_ANIMATION_KEY))
        .ok_or("Authored animation did not reach the runtime mesh")?;
    if *binding != authored_pose() {
        return Err(format!("Unexpected runtime animation: {binding}"));
    }
    let snapshot = host.author_snapshot()?;
    let actual = snapshot
        .items
        .iter()
        .filter(|item| item.id == owner)
        .map(|item| item.mesh.vertices.as_slice())
        .collect::<Vec<_>>();
    if actual.is_empty() {
        return Err("GameHost returned no vertices for the authored pose".into());
    }
    let model = host.content.load_model(animation_bench::MODEL)?;
    let default_clip = model
        .animation_clips()
        .iter()
        .position(|clip| clip.applicable())
        .ok_or("Reference model has no default clip")?;
    let sample = |clip, time| {
        model.sample_clip(clip, time).map(|primitives| {
            primitives
                .into_iter()
                .map(|primitive| primitive.mesh.vertices)
                .collect::<Vec<_>>()
        })
    };
    let expected = sample(CLIP, snapshot.time * SPEED as f32)?;
    let without_clip = sample(default_clip, snapshot.time * SPEED as f32)?;
    let without_speed = sample(CLIP, snapshot.time)?;
    if !actual
        .iter()
        .copied()
        .eq(expected.iter().map(Vec::as_slice))
        || expected == without_clip
        || expected == without_speed
    {
        return Err(
            "Host pose must match the authored clip and speed and differ from both controls".into(),
        );
    }
    Ok(json!({
        "owner": owner,
        "seconds": snapshot.time,
        "binding": authored_pose(),
        "clip_name": model.animation_clips()[CLIP].name,
        "default_clip": default_clip,
        "actual_vertices_sha256": digest(actual)?,
        "expected_vertices_sha256": digest(expected)?,
        "default_clip_vertices_sha256": digest(without_clip)?,
        "default_speed_vertices_sha256": digest(without_speed)?,
    }))
}

fn is_zero(value: &u32) -> bool {
    *value == 0
}

fn sum_sites(readings: Vec<Reading>) -> BTreeMap<Site, Section> {
    let mut totals = BTreeMap::<Site, Section>::new();
    for reading in readings {
        let section = totals.entry(reading.site).or_default();
        section.calls += 1;
        section.ns += reading.ns;
        section.payloads += u32::from(reading.has_payload);
    }
    totals
}

fn digest(value: impl Serialize) -> Result<String, String> {
    let bytes = serde_json::to_vec(&value).map_err(|error| error.to_string())?;
    Ok(hash_bytes(&bytes))
}

fn combat_input(frame: usize) -> GameInput {
    // Same movement/attack sequence as the RV-C replay, now through animated S2.
    let movement: [f32; 2] = match frame % 180 {
        0..40 => [0., -0.6],
        40..65 => [0.5, 0.],
        65..105 => [0., 0.6],
        105..130 => [-0.5, 0.],
        _ => [0., 0.],
    };
    let aim: Value = json!([0., 0., 0.]);
    let mut input = GameInput {
        values: BTreeMap::from([
            ("movement".into(), json!(movement)),
            ("aim_world".into(), aim.clone()),
        ]),
        ..Default::default()
    };
    if frame.is_multiple_of(22) {
        input.actions.insert("attack".into());
        input.action_values.insert("aim_world".into(), aim);
    }
    input
}
