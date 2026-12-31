//! Local diagnostic only. Copied into a disposable archive by fox_probe.py.
use module_engine_core::{GameInput, canonical_contract_hash};
use module_engine_player::{package::build_package_host, write_png};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    fs,
    io::{BufWriter, Write},
    path::Path,
};

const CAPTURES: [u64; 11] = [60, 240, 315, 328, 329, 330, 331, 360, 390, 419, 450];

// Two deterministic 64-bit streams over exact f32 coordinate bits. No mesh JSON.
#[derive(Clone, Copy)]
struct PoseHash(u64, u64);
impl PoseHash {
    fn new() -> Self {
        Self(0xcbf29ce484222325, 0x84222325cbf29ce4)
    }
    fn word(&mut self, value: u64) {
        for b in value.to_le_bytes() {
            self.0 = (self.0 ^ u64::from(b)).wrapping_mul(0x100000001b3);
            self.1 = (self.1 ^ u64::from(b))
                .rotate_left(7)
                .wrapping_mul(0x9e3779b185ebca87);
        }
    }
    fn hex(self) -> String {
        format!("{:016x}{:016x}", self.0, self.1)
    }
}
fn put(writer: &mut BufWriter<fs::File>, row: &Value) -> Result<(), String> {
    serde_json::to_writer(&mut *writer, row).map_err(|e| e.to_string())?;
    writer.write_all(b"\n").map_err(|e| e.to_string())
}
fn check(ok: bool, message: &str) -> Result<(), String> {
    if ok { Ok(()) } else { Err(message.into()) }
}
fn main() -> Result<(), String> {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    let [package, output, assignment_path, aa] = args.as_slice() else {
        return Err(
            "fox_followup_probe <sealed-package> <new-output> <assignments.json> <fxaa|taa>".into(),
        );
    };
    let root = Path::new(package)
        .canonicalize()
        .map_err(|e| e.to_string())?;
    let output = Path::new(output);
    fs::create_dir_all(output).map_err(|e| e.to_string())?;
    let aa = aa.to_str().ok_or("Non-UTF8 AA")?;
    check(matches!(aa, "fxaa" | "taa"), "Unknown AA")?;
    let assignments: Value =
        serde_json::from_slice(&fs::read(assignment_path).map_err(|e| e.to_string())?)
            .map_err(|e| e.to_string())?;
    let expected: BTreeMap<u64, Value> = assignments["owners"]
        .as_array()
        .ok_or("Missing owners")?
        .iter()
        .map(|v| Ok((v["owner"].as_u64().ok_or("Missing owner")?, v.clone())))
        .collect::<Result<_, String>>()?;
    check(expected.len() == 50, "Expected 50 unique Fox owners")?;
    let mut host = build_package_host(&root, false, false)?;
    host.set_frame_profiling(true);
    host.set_detailed_stats(false); // Only RGBA readback; counters enabled separately in local Vulkan hook.
    let controller = host
        .accepted_document()
        .game
        .as_ref()
        .ok_or("Missing packaged game")?
        .execution
        .stages
        .iter()
        .flat_map(|stage| &stage.nodes)
        .find(|node| node.id == "game-controller")
        .ok_or("Missing native controller")?;
    check(
        controller.module == "game.interaction-feedback",
        "Unexpected controller module",
    )?;
    let controller_hash = canonical_contract_hash(controller)?;
    let mut rows =
        BufWriter::new(fs::File::create(output.join("ticks.jsonl")).map_err(|e| e.to_string())?);
    let schedule: Option<Value> = std::env::var_os("ME_TEMPORAL_SCHEDULE").map(|p| {
        serde_json::from_slice(&fs::read(p).expect("read schedule")).expect("valid schedule")
    });
    let last_tick = schedule
        .as_ref()
        .and_then(|v| v["last_tick"].as_u64())
        .unwrap_or(450);
    let mut capture_ticks = CAPTURES.to_vec();
    if schedule.is_some() {
        capture_ticks.extend([451, 479, 480, 481, 519, 520, 521, 559, 560, 561, 600]);
    }
    put(
        &mut rows,
        &json!({"kind":"header","schema_version":1,"aa":aa,"package":root,
        "compiled_features":module_engine_player::compiled_features(),"device":host.device,
        "native_controller_sha256":controller_hash,
        "services_enabled":false,"scope":"diagnostic fixed-step synchronous GPU/readback; not a performance measurement",
        "pose_hash":"two deterministic u64 streams over local f32 position bits and primitive delimiters; all vertices, no mesh JSON",
        "capture_ticks":capture_ticks,"dt":1.0/60.0,"frames_per_tick":1}),
    )?;
    for tick in 1..=last_tick {
        if let Some(point) = schedule
            .as_ref()
            .and_then(|v| v["cameras"].as_array())
            .and_then(|points| points.iter().find(|p| p["tick"].as_u64() == Some(tick)))
        {
            host.camera =
                serde_json::from_value(point["camera"].clone()).map_err(|e| e.to_string())?;
        }
        let accepted = host.step_budget(1.0 / 60.0, &GameInput::default(), 1)?;
        check(
            accepted == 1 && host.session.state().tick == tick,
            "Expected one accepted fixed step",
        )?;
        eprintln!("ME_FOX_STAGE {}", json!({"tick":tick,"phase":"neutral"}));
        let scene = host.author_snapshot()?;
        let mut owners = Vec::with_capacity(50);
        for (&owner, assignment) in &expected {
            let mesh = host
                .session
                .state()
                .world
                .component(owner, "mesh")
                .cloned()
                .ok_or("Fox mesh missing")?;
            check(
                mesh["path"] == "assets/models/Fox.glb",
                "Owner changed model",
            )?;
            check(
                mesh["animation"]["solver"] == json!({"id":"animation.gltf","version":1}),
                "Wrong pose solver",
            )?;
            let settings = &mesh["animation"]["settings"]["animation.gltf"];
            check(
                settings["clip"] == assignment["variant"] && settings["speed"] == json!(1.0),
                "Wrong clip/speed",
            )?;
            let index = settings["clip"].as_u64().ok_or("Missing clip")? as usize;
            let model = host.content.load_model("assets/models/Fox.glb")?;
            let clip = model
                .animation_clips()
                .get(index)
                .ok_or("Actual loaded model has no selected clip")?;
            let mut hash = PoseHash::new();
            let mut vertices = 0_usize;
            let mut primitives = 0_usize;
            let mut models = Vec::new();
            for item in scene.items.iter().filter(|i| i.id == owner) {
                check(
                    item.mesh.skin_pose.is_none(),
                    "Neutral proof must contain actually deformed CPU vertices",
                )?;
                primitives += 1;
                hash.word(item.mesh.vertices.len() as u64);
                for vertex in &item.mesh.vertices {
                    for coordinate in vertex {
                        check(coordinate.is_finite(), "Nonfinite posed vertex")?;
                        hash.word(u64::from(coordinate.to_bits()));
                    }
                }
                vertices += item.mesh.vertices.len();
                models.push(item.model);
            }
            check(vertices > 0 && primitives > 0, "No rendered Fox primitives")?;
            owners.push(json!({"owner":owner,"pose_hash":hash.hex(),"vertices":vertices,"primitives":primitives,
                "models":models,"settings":settings,"solver":mesh["animation"]["solver"],
                "clip_name":clip.name,"clip_duration":clip.duration,"expected_clip":assignment["clip"],
                "phase_offset_seconds":assignment["offset_seconds"]}));
        }
        let neutral_time = scene.time;
        drop(scene);
        eprintln!("ME_FOX_STAGE {}", json!({"tick":tick,"phase":"render"}));
        let frame = host.render(1920, 1080)?;
        check(
            frame.is_valid() && frame.gpu.is_none() && frame.width == 1920 && frame.height == 1080,
            "Expected complete 1920x1080 RGBA readback",
        )?;
        let system_states = host.session.system_states();
        let controller_state = system_states
            .get("game-controller")
            .ok_or("No snapshot from the native controller")?;
        check(
            controller_state["ticks"].as_u64() == Some(tick),
            "Native controller did not advance",
        )?;
        let capture = if capture_ticks.contains(&tick) {
            let stem = format!("tick-{tick:03}");
            fs::write(output.join(format!("{stem}.rgba")), &frame.rgba)
                .map_err(|e| e.to_string())?;
            write_png(&output.join(format!("{stem}.png")), &frame)?;
            Some(stem)
        } else {
            None
        };
        put(
            &mut rows,
            &json!({"kind":"tick","tick":tick,"time":host.session.state().time,
            "neutral_time":neutral_time,"camera":host.camera,"owners":owners,
            "state_sha256":canonical_contract_hash(host.session.state())?,
            "systems_sha256":canonical_contract_hash(&system_states)?,
            "events_sha256":canonical_contract_hash(&host.session.events())?,
            "controller_state":controller_state,"diagnostics":host.game_diagnostics(),
            "timings":frame.timings,"capture":capture}),
        )?;
        if tick % 30 == 0 {
            rows.flush().map_err(|e| e.to_string())?;
        }
    }
    put(
        &mut rows,
        &json!({"kind":"complete","ticks":last_tick,"captures":capture_ticks.len(),
        "renderer_performance":host.renderer_performance()}),
    )?;
    rows.flush().map_err(|e| e.to_string())?;
    drop(slot);
    drop(host);
    module_engine_jobs::finish_background_jobs()?;
    module_engine_jobs::finish_artifact_cleanup(std::time::Duration::from_secs(10))?;
    Ok(())
}
