//! Isolated real GameHost experiment. It never opens or rewrites authored projects.
mod clock;
mod network;
#[path = "../../../../crates/native-ui/src/native_scene_viewer.rs"]
mod viewer;
use module_engine_core::GameInput;
use module_engine_host::{GameHost, HostOptions, RenderMode};
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeSet,
    fs::{self, OpenOptions},
    io::{BufWriter, Write},
    path::{Path, PathBuf},
    sync::{Arc, atomic::Ordering, mpsc},
    thread,
    time::{Duration, Instant},
};

const WIDTH: usize = 1920;
const HEIGHT: usize = 1080;
const BYTES: usize = WIDTH * HEIGHT * 4;
const PROTOCOL: &str = "moduleengine.native_scene.v1";
#[derive(Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct Config {
    mode: String,
    project: PathBuf,
    backend_root: PathBuf,
    ticks: u64,
    warmup: u64,
    hz: u64,
    profiling: bool,
    game_id: String,
    token: String,
    timeout_ms: u64,
    #[serde(default)]
    hold_tick: u64,
    #[serde(default)]
    hold_ms: u64,
    #[serde(default)]
    capture_ticks: Vec<u64>,
    tape: String,
    #[serde(default)]
    hash_frames: bool,
}
fn hash(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}
fn ns(d: Duration) -> u64 {
    d.as_nanos().min(u128::from(u64::MAX)) as u64
}
fn create(path: impl AsRef<Path>) -> Result<std::fs::File, String> {
    OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
        .map_err(|e| e.to_string())
}
fn json_file(path: impl AsRef<Path>, value: &Value) -> Result<(), String> {
    let mut f = create(path)?;
    serde_json::to_writer_pretty(&mut f, value).map_err(|e| e.to_string())?;
    f.write_all(b"\n").map_err(|e| e.to_string())?;
    f.sync_all().map_err(|e| e.to_string())
}
fn row(out: &mut impl Write, value: &Value) -> Result<(), String> {
    serde_json::to_writer(&mut *out, value).map_err(|e| e.to_string())?;
    out.write_all(b"\n").map_err(|e| e.to_string())
}
fn validate(c: &Config) -> Result<(), String> {
    if !["no-consumer", "stream", "standalone-window"].contains(&c.mode.as_str())
        || c.tape != "g1-loop-v1"
    {
        return Err("unsupported mode or tape".into());
    }
    if !(121..=3600).contains(&c.ticks)
        || c.warmup >= c.ticks
        || ![0, 60].contains(&c.hz)
        || !(1000..=180_000).contains(&c.timeout_ms)
    {
        return Err("invalid bounded run duration".into());
    }
    if c.game_id.len() != 32
        || c.token.len() != 64
        || !c
            .game_id
            .bytes()
            .chain(c.token.bytes())
            .all(|b| b.is_ascii_hexdigit())
    {
        return Err("invalid identity".into());
    }
    if !c.project.is_absolute()
        || !c.backend_root.is_absolute()
        || c.capture_ticks.len() > 8
        || c.capture_ticks.iter().any(|t| *t == 0 || *t > c.ticks)
        || c.hold_ms > 10_000
        || c.hold_tick > c.ticks
        || (c.hold_ms > 0 && c.hold_tick == 0)
    {
        return Err("invalid paths/capture/hold".into());
    }
    Ok(())
}
/// Deterministic real input. Tick 60 is victory; tick 240 is a restarted board
/// after an east/west cycle, deliberately not the same gameplay state.
fn tape(tick: u64) -> GameInput {
    if tick == 1 {
        let mut i = module_engine_g1::action_input("g1.set_volumes");
        i.action_values.insert("g1.music_volume".into(), json!(0.0));
        i.action_values.insert("g1.sfx_volume".into(), json!(0.0));
        return i;
    }
    let action = if tick == 2 {
        "g1.play"
    } else {
        match tick % 120 {
            20 => "g1.east",
            40 => "g1.west",
            60 => "g1.north",
            100 => "g1.restart",
            _ => "",
        }
    };
    if action.is_empty() {
        GameInput::default()
    } else {
        module_engine_g1::action_input(action)
    }
}
struct Pending {
    command: network::Command,
    network: bool,
}
fn result(
    server: Option<&network::Server>,
    pending: &Pending,
    tick: u64,
    revision: u64,
    reason: Option<&str>,
    records: &mut Vec<Value>,
) {
    let mut value = json!({"op":"result","seq":pending.command.seq,"kind":pending.command.kind,"action":pending.command.action,"ok":reason.is_none(),"reason":reason,"applied_tick":tick,"revision":revision,"applied_qpc":clock::now()});
    if pending.network
        && let Some(s) = server
        && let Some(entry) = s
            .shared
            .ledger
            .lock()
            .expect("ledger")
            .entries
            .get_mut(&pending.command.seq)
    {
        value["admission_to_apply_ns"] = json!(ns(entry.submitted.elapsed()));
        assert!(entry.result.is_none(), "accepted command resolved twice");
        entry.result = Some(value.clone());
    }
    records.push(value);
}
fn run_game(
    c: Config,
    shared: Arc<viewer::SharedView>,
    local: mpsc::Receiver<Value>,
) -> Result<(), String> {
    let mut server = if c.mode == "stream" {
        Some(network::Server::start(
            c.game_id.clone(),
            c.token.clone(),
            c.ticks,
        )?)
    } else {
        None
    };
    let ready = json!({"op":"ready","protocol":PROTOCOL,"phase":"preparing","pid":std::process::id(),"game_id":c.game_id,"port":server.as_ref().map_or(0,|s|s.port),"width":WIDTH,"height":HEIGHT,"frame_bytes":BYTES,"clock":clock::metadata(),"device":null,"project_sha256":hash(&fs::read(&c.project).map_err(|e|e.to_string())?)});
    json_file("ready.json", &ready)?;
    println!("{ready}");
    let prep = Instant::now();
    let loaded = module_engine_project::read_project_source(&c.project)?;
    // Existing opt-in mute is applied on the actual Host owner thread before
    // AudioService construction. Source requests remain enabled and untouched.
    module_engine_core::hot_path_probe::set_mute_audio(true);
    let mut host = GameHost::build(
        loaded.document,
        module_engine_player::composition_at(&c.backend_root)?,
        HostOptions {
            asset_root: c.project.parent().ok_or("project parent")?.to_path_buf(),
            backend_root: Some(c.backend_root.clone()),
            compile_root: Some(
                std::env::current_dir()
                    .map_err(|e| e.to_string())?
                    .join("compile"),
            ),
            render: RenderMode::Graph,
            services: module_engine_player::service_registry_at(
                std::env::current_dir()
                    .map_err(|e| e.to_string())?
                    .join("service-state"),
            )?,
            script_runtimes: module_engine_player::script_runtime_registry()?,
            services_enabled: true,
        },
        None,
    )?;
    if !host.slots.is_empty() || !host.script_sources.is_empty() {
        return Err("native scene unexpectedly contains Custom Rust".into());
    }
    let audio = host.services.diagnostics();
    if audio["audio.wav"]["master_volume"].as_f64() != Some(0.0) {
        return Err(format!("audio mute not effective before Play: {audio}"));
    }
    host.services.prepare_for_play();
    host.enable_uncapped_presentation();
    host.set_frame_profiling(c.profiling);
    let prepare_ns = ns(prep.elapsed());
    let mut samples = BufWriter::with_capacity(262144, create("samples.jsonl")?);
    let mut inputs = BufWriter::with_capacity(65536, create("inputs.jsonl")?);
    let mut events = BufWriter::with_capacity(65536, create("game-events.jsonl")?);
    row(
        &mut events,
        &json!({"event":"prepared","qpc":clock::now(),"device":host.device,"prepare_ns":prepare_ns,"audio":audio,"clock":clock::metadata()}),
    )?;
    let start = Instant::now();
    let mut next_step = start + Duration::from_secs_f64(1.0 / 60.0);
    let dt = Duration::from_secs_f64(1.0 / 60.0);
    let mut tick = 0;
    let mut revision = 0;
    let mut frame_seq = 0u64;
    let mut paused = false;
    let mut hold_end = None;
    let mut held = false;
    let mut paused_ns = 0u64;
    let mut paused_since: Option<Instant> = None;
    let mut last_frame = start;
    let mut tick_done_qpc = clock::now();
    let mut last_applied = 0;
    let mut state_sha = String::new();
    let mut input_digest = Sha256::new();
    let mut outcome_digest = Sha256::new();
    let mut captures = Vec::new();
    let mut captured = BTreeSet::new();
    let mut commands = Vec::new();
    let mut queued = std::collections::VecDeque::new();
    let mut local_seq = 1u64;
    let initial_perf = host.renderer_performance();
    loop {
        let iteration = Instant::now();
        if iteration.duration_since(start) > Duration::from_millis(c.timeout_ms)
            || frame_seq >= 100_000
        {
            return Err("bounded run timeout/frame limit".into());
        }
        if let Some(s) = &server {
            for command in s
                .commands
                .try_iter()
                .take(network::COMMAND_CAPACITY.saturating_sub(queued.len()))
            {
                queued.push_back(Pending {
                    command,
                    network: true,
                });
            }
        }
        for value in local
            .try_iter()
            .take(network::COMMAND_CAPACITY.saturating_sub(queued.len()))
        {
            // Local commands use the same parser and monotonic intent sequence.
            let mut v = value;
            v["session"] = json!(1);
            if let Ok(command) = network::parse_command(&v, 1)
                && command.seq == local_seq
                && local_seq <= network::LEDGER_CAPACITY as u64
            {
                local_seq += 1;
                queued.push_back(Pending {
                    command,
                    network: false,
                });
            }
        }
        let mut chosen = None;
        while let Some(p) = queued.pop_front() {
            match p.command.kind.as_str() {
                "pause" => {
                    paused = true;
                    revision += 1;
                    last_applied = p.command.seq;
                    result(server.as_ref(), &p, tick, revision, None, &mut commands);
                }
                "resume" => {
                    paused = false;
                    hold_end = None;
                    revision += 1;
                    last_applied = p.command.seq;
                    result(server.as_ref(), &p, tick, revision, None, &mut commands);
                }
                "input" if paused || hold_end.is_some() => result(
                    server.as_ref(),
                    &p,
                    tick,
                    revision,
                    Some("paused_input"),
                    &mut commands,
                ),
                "input" => {
                    chosen = Some(p);
                    break;
                }
                _ => return Err("admitted invalid command".into()),
            }
        }
        if hold_end.is_some_and(|end| iteration >= end) {
            hold_end = None;
            row(
                &mut events,
                &json!({"event":"hold_expired","tick":tick,"qpc":clock::now()}),
            )?;
        }
        let stopped = paused || hold_end.is_some();
        let mut step_ns = 0;
        let mut host_step_ns = 0;
        if stopped {
            paused_since.get_or_insert(iteration);
            next_step = iteration + dt;
        } else if c.hz == 0 || iteration >= next_step {
            if let Some(since) = paused_since.take() {
                paused_ns =
                    paused_ns.saturating_add(ns(iteration.saturating_duration_since(since)));
            }
            // A command accepted during the previous render must be drained and
            // resolved before the terminal step closes admission atomically.
            if let Some(s) = &server
                && !s
                    .shared
                    .ledger
                    .lock()
                    .expect("ledger")
                    .begin_step(chosen.is_some())
            {
                if let Some(p) = chosen {
                    queued.push_front(p);
                }
                continue;
            }
            let step_start = Instant::now();
            tick += 1;
            let input = chosen.as_ref().map_or_else(
                || tape(tick),
                |p| {
                    module_engine_g1::action_input(
                        p.command.action.as_deref().expect("input action"),
                    )
                },
            );
            let bytes = serde_json::to_vec(&input).map_err(|e| e.to_string())?;
            input_digest.update(tick.to_le_bytes());
            input_digest.update(&bytes);
            let host_start = Instant::now();
            if host.step_budget(1.0 / 60.0, &input, 1)? != 1 {
                return Err("fixed simulation did not advance exactly one step".into());
            }
            host_step_ns = ns(host_start.elapsed());
            tick_done_qpc = clock::now();
            if let Some(s) = &server {
                s.shared.completed_tick.store(tick, Ordering::Release);
                if s.shared.socket_blocked.load(Ordering::Acquire) {
                    s.shared
                        .stats
                        .tick_while_blocked
                        .fetch_add(1, Ordering::Relaxed);
                }
            }
            let state = serde_json::to_vec(host.session.state()).map_err(|e| e.to_string())?;
            state_sha = hash(&state);
            outcome_digest.update(tick.to_le_bytes());
            outcome_digest.update(&state);
            row(
                &mut inputs,
                &json!({"tick":tick,"input":input,"state_sha256":state_sha,"view":host.game_diagnostics()}),
            )?;
            revision += 1;
            if let Some(p) = chosen.take() {
                last_applied = p.command.seq;
                result(server.as_ref(), &p, tick, revision, None, &mut commands);
            }
            next_step += dt;
            step_ns = ns(step_start.elapsed());
            if !held && c.hold_ms > 0 && tick == c.hold_tick {
                held = true;
                let held_at = Instant::now();
                paused_since.get_or_insert(held_at);
                hold_end = Some(held_at + Duration::from_millis(c.hold_ms));
                row(
                    &mut events,
                    &json!({"event":"hold_started","tick":tick,"qpc":clock::now(),"hold_ms":c.hold_ms}),
                )?;
            }
        }
        if let Some(p) = chosen {
            queued.push_front(p);
        }
        if tick == 0 {
            thread::yield_now();
            continue;
        }
        // Bind session before rendering; an intervening reconnect invalidates this
        // frame instead of relabelling old content for the new connection.
        let session = server
            .as_ref()
            .map_or(0, |s| s.shared.session.load(Ordering::Acquire));
        host.camera.yaw = 0.55 + tick as f32 * 0.0007;
        let before = host.renderer_performance();
        let render_start = Instant::now();
        let frame = host.render(WIDTH, HEIGHT)?;
        let render_ns = ns(render_start.elapsed());
        let render_done_qpc = clock::now();
        let validate_start = Instant::now();
        if !frame.is_valid()
            || frame.width != WIDTH
            || frame.height != HEIGHT
            || frame.rgba.len() != BYTES
            || frame.gpu.is_some()
            || frame.rgba.as_chunks::<4>().0.iter().any(|p| p[3] != 255)
        {
            return Err("expected real opaque Vulkan CPU readback".into());
        }
        let validation_ns = ns(validate_start.elapsed());
        let after = host.renderer_performance();
        if after
            .cpu_readback_bytes
            .saturating_sub(before.cpu_readback_bytes)
            < BYTES as u64
        {
            return Err("renderer did not account real CPU readback".into());
        }
        frame_seq += 1;
        let completed = tick == c.ticks;
        let rgba_sha =
            if c.hash_frames || (c.capture_ticks.contains(&tick) && !captured.contains(&tick)) {
                Some(hash(&frame.rgba))
            } else {
                None
            };
        let mut header = json!({"op":"state","protocol":PROTOCOL,"phase":"running","game_id":c.game_id,"session":session,"frame_seq":frame_seq,"tick":tick,"revision":revision,"paused":stopped||hold_end.is_some(),"last_applied":last_applied,"width":WIDTH,"height":HEIGHT,"frame_len":BYTES,"render_done_qpc":render_done_qpc,"tick_done_qpc":tick_done_qpc,"clock":clock::metadata(),"state_sha256":state_sha,"rgba_sha256":rgba_sha,"view":host.game_diagnostics(),"camera":{"yaw":host.camera.yaw,"pitch":host.camera.pitch,"distance":host.camera.distance,"target":host.camera.target},"completed":completed,"device":host.device});
        if c.capture_ticks.contains(&tick) && captured.insert(tick) {
            let file = format!("frame-tick{tick}-frame{frame_seq}.rgba");
            let mut output = create(&file)?;
            output.write_all(&frame.rgba).map_err(|e| e.to_string())?;
            output.sync_all().map_err(|e| e.to_string())?;
            let meta = format!("frame-tick{tick}-frame{frame_seq}.json");
            json_file(&meta, &header)?;
            captures.push(json!({"tick":tick,"frame_seq":frame_seq,"file":file,"metadata":meta,"sha256":rgba_sha}));
        }
        let rgba = Arc::new(frame.rgba);
        let handoff_start = Instant::now();
        if c.mode == "standalone-window" {
            shared.publish(Arc::new(viewer::SceneFrame {
                header: header.clone(),
                rgba: rgba.clone(),
            }))?;
        }
        if let Some(s) = &server {
            s.shared.completed_tick.store(tick, Ordering::Release);
            if session > 0 {
                let image = s.shared.image.load(Ordering::Acquire);
                if !image {
                    header["frame_len"] = json!(0);
                }
                let mut bytes = serde_json::to_vec(&header).map_err(|e| e.to_string())?;
                bytes.push(b'\n');
                network::publish(
                    &s.shared,
                    network::Frame {
                        session,
                        header: bytes,
                        rgba: if image { rgba } else { Arc::new(Vec::new()) },
                    },
                );
            }
        }
        let handoff_ns = ns(handoff_start.elapsed());
        row(
            &mut samples,
            &json!({"frame_seq":frame_seq,"tick":tick,"measured":tick>c.warmup,"step_ns":step_ns,"host_step_ns":host_step_ns,"render_ns":render_ns,"handoff_ns":handoff_ns,"validation_ns":validation_ns,"newframe_interval_ns":ns(iteration.saturating_duration_since(last_frame)),"render_done_qpc":render_done_qpc,"tick_done_qpc":tick_done_qpc,"cpu_readback_bytes_delta":after.cpu_readback_bytes-before.cpu_readback_bytes,"renderer_performance":after,"frame_timings":frame.timings,"paused":stopped||hold_end.is_some()}),
        )?;
        last_frame = iteration;
        if completed {
            break;
        }
    }
    let elapsed_ns = ns(start.elapsed());
    if let Some(s) = &server {
        s.close_admission();
        let ledger = s.shared.ledger.lock().expect("ledger");
        if ledger.entries.values().any(|e| e.result.is_none()) {
            return Err("accepted command missing terminal result".into());
        }
    }
    // Bounded final drain, excluded from active run elapsed. Slow/hung clients
    // cannot hold the game open; a lost final frame is not a successful display.
    if let Some(s) = &mut server {
        s.stop();
    }
    samples.flush().map_err(|e| e.to_string())?;
    inputs.flush().map_err(|e| e.to_string())?;
    events.flush().map_err(|e| e.to_string())?;
    let perf = host.renderer_performance();
    let stats = server.as_ref().map(|s| &s.shared.stats);
    let load = |f: fn(&network::Stats) -> &std::sync::atomic::AtomicU64| {
        stats.map_or(0, |s| f(s).load(Ordering::Relaxed))
    };
    json_file(
        "result.json",
        &json!({"completed":true,"mode":c.mode,"ticks":c.ticks,"warmup":c.warmup,"final_tick":tick,"frames":frame_seq,"elapsed_ns":elapsed_ns,"paused_ns":paused_ns,"active_simulation_ns":elapsed_ns.saturating_sub(paused_ns),"tempo":tick as f64/60.0/(elapsed_ns.saturating_sub(paused_ns) as f64/1e9),"prepare_ns":prepare_ns,"input_sha256":format!("{:x}",input_digest.finalize()),"outcome_sha256":format!("{:x}",outcome_digest.finalize()),"cpu_readback_bytes":perf.cpu_readback_bytes.saturating_sub(initial_perf.cpu_readback_bytes),"renderer_performance":perf,"device":host.device,"clock":clock::metadata(),"audio":host.services.diagnostics(),"mailbox":{"capacity":1,"peak":stats.map_or(0,|s|s.peak_pending.load(Ordering::Relaxed)),"replaced":load(|s|&s.replaced)},"transport":{"sent_bytes":load(|s|&s.sent),"received_bytes":load(|s|&s.received),"frames":load(|s|&s.frames),"write_would_block":load(|s|&s.write_would_block),"partial_writes":load(|s|&s.partial_writes),"tick_while_blocked":load(|s|&s.tick_while_blocked),"first_would_block_tick":load(|s|&s.first_would_block_tick),"last_would_block_tick":load(|s|&s.last_would_block_tick)},"commands":commands,"captures":captures,"samples_file":"samples.jsonl","profiling":c.profiling,"tape":c.tape,"width":WIDTH,"height":HEIGHT,"shipping_zero_copy":false}),
    )?;
    shared.completed.store(true, Ordering::Release);
    Ok(())
}
fn entry() -> Result<(), String> {
    let args = std::env::args().collect::<Vec<_>>();
    if args.len() != 3 || args[1] != "--native-scene-game" {
        return Err("usage: NativeSceneGame --native-scene-game <absolute config.json>".into());
    }
    let path = Path::new(&args[2]);
    if !path.is_absolute() {
        return Err("absolute config path required".into());
    }
    let config: Config = serde_json::from_slice(&fs::read(path).map_err(|e| e.to_string())?)
        .map_err(|e| e.to_string())?;
    validate(&config)?;
    let cwd = std::env::current_dir().map_err(|e| e.to_string())?;
    #[cfg(windows)]
    if !matches!(cwd.components().next(), Some(std::path::Component::Prefix(p)) if matches!(p.kind(), std::path::Prefix::Disk(b'E'|b'e')|std::path::Prefix::VerbatimDisk(b'E'|b'e')))
    {
        return Err("private run outputs must remain on E:".into());
    }
    let backend_root = config.backend_root.clone();
    let shared = Arc::new(viewer::SharedView::default());
    let output = shared.clone();
    let (tx, rx) = mpsc::sync_channel(network::COMMAND_CAPACITY);
    let mode = config.mode.clone();
    let timeout_ms = config.timeout_ms;
    let game = thread::spawn(move || {
        let result = run_game(config, output.clone(), rx);
        if let Err(e) = &result {
            *output.failure.lock().expect("failure") = Some(e.clone());
            output.completed.store(true, Ordering::Release);
        }
        result
    });
    let view = if mode == "standalone-window" {
        viewer::run(
            backend_root,
            shared,
            tx,
            viewer::ViewOptions {
                title: "Native Scene Game — Crate Garden".into(),
                commands: false,
                timeout_ms,
            },
        )
    } else {
        drop(tx);
        Ok(())
    };
    let game = game.join().map_err(|_| "Game owner panicked".to_string())?;
    game?;
    view
}
fn main() {
    if let Err(e) = entry() {
        eprintln!("NativeSceneGame: {e}");
        std::process::exit(1);
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn tape_is_real_and_changes_control_ticks() {
        assert!(tape(1).actions.contains("g1.set_volumes"));
        assert!(tape(2).actions.contains("g1.play"));
        assert!(tape(60).actions.contains("g1.north"));
        assert!(tape(240).actions.is_empty());
    }
}
