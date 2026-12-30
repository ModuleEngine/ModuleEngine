//! Real actor acceptance. Client-call timings are not presentation/FPS metrics.
use crate::{
    game_host::GameHost,
    game_worker::{GameSnapshot, GameWorker, WorkerCommand, WorkerReplyKind},
};
use module_engine_core::{GameInput, GraphDocument};
use module_engine_editor_composition::arpg::{ArpgInput, GameInputExt};
use serde::Serialize;
use serde_json::{Value, json};
use std::{
    fs,
    path::{Path, PathBuf},
    sync::Arc,
    thread,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

const SLOW_NATIVE_MS: u64 = 80;
const WAIT: Duration = Duration::from_secs(12);

#[derive(Default)]
struct ClientTimings {
    poll: Vec<f64>,
    input: Vec<f64>,
    command: Vec<f64>,
}

#[derive(Serialize)]
struct Statistics {
    count: usize,
    median_ms: f64,
    p95_ms: f64,
    max_ms: f64,
}
fn statistics(values: &[f64]) -> Statistics {
    let mut sorted = values.to_vec();
    sorted.sort_by(f64::total_cmp);
    let percentile = |fraction: f64| {
        sorted
            .get(((sorted.len() as f64 * fraction).ceil() as usize).saturating_sub(1))
            .copied()
            .unwrap_or(0.)
    };
    Statistics {
        count: sorted.len(),
        median_ms: percentile(0.5),
        p95_ms: percentile(0.95),
        max_ms: sorted.last().copied().unwrap_or(0.),
    }
}
fn ensure(condition: bool, message: impl Into<String>) -> Result<(), String> {
    if condition {
        Ok(())
    } else {
        Err(message.into())
    }
}
fn millis(started: Instant) -> f64 {
    started.elapsed().as_secs_f64() * 1000.
}
fn poll(worker: &mut GameWorker, timings: &mut ClientTimings) -> Option<Arc<GameSnapshot>> {
    let started = Instant::now();
    let result = worker.latest();
    timings.poll.push(millis(started));
    result
}
fn command(
    worker: &GameWorker,
    mut command: WorkerCommand,
    timings: &mut ClientTimings,
) -> Result<(), String> {
    let deadline = Instant::now() + WAIT;
    loop {
        let started = Instant::now();
        let result = worker.try_command(command);
        timings.command.push(millis(started));
        match result {
            Ok(()) => return Ok(()),
            Err(returned) => command = returned,
        }
        ensure(
            worker.is_alive(),
            "Game worker stopped before accepting a command",
        )?;
        ensure(
            Instant::now() < deadline,
            "Game worker command queue did not drain",
        )?;
        thread::sleep(Duration::from_millis(1));
    }
}
fn input(
    worker: &GameWorker,
    mut input: GameInput,
    timings: &mut ClientTimings,
) -> Result<Option<u64>, String> {
    let deadline = Instant::now() + WAIT;
    loop {
        let started = Instant::now();
        let result = worker.submit_input(input);
        timings.input.push(millis(started));
        match result {
            Ok(sequence) => return Ok(sequence),
            Err(returned) => input = returned,
        }
        ensure(
            worker.is_alive(),
            "Game worker stopped before accepting input",
        )?;
        ensure(
            Instant::now() < deadline,
            "Game worker input queue did not drain",
        )?;
        thread::sleep(Duration::from_millis(1));
    }
}
#[derive(Debug, PartialEq)]
enum SnapshotWait {
    Ready,
    Pending,
    TerminalFault,
}
fn snapshot_wait(
    ready: bool,
    faulted: bool,
    epoch: u64,
    progress_epoch: Option<u64>,
) -> SnapshotWait {
    if ready {
        SnapshotWait::Ready
    } else if faulted && progress_epoch.is_some_and(|minimum| epoch >= minimum) {
        SnapshotWait::TerminalFault
    } else {
        SnapshotWait::Pending
    }
}
fn wait_snapshot(
    worker: &mut GameWorker,
    timings: &mut ClientTimings,
    reason: &str,
    ready: impl FnMut(&GameSnapshot) -> bool,
) -> Result<Arc<GameSnapshot>, String> {
    wait_snapshot_policy(worker, timings, reason, None, ready)
}
fn wait_snapshot_policy(
    worker: &mut GameWorker,
    timings: &mut ClientTimings,
    reason: &str,
    progress_epoch: Option<u64>,
    mut ready: impl FnMut(&GameSnapshot) -> bool,
) -> Result<Arc<GameSnapshot>, String> {
    let deadline = Instant::now() + WAIT;
    let mut latest = None;
    loop {
        if let Some(snapshot) = poll(worker, timings) {
            match snapshot_wait(
                ready(&snapshot),
                snapshot.fault.is_some(),
                snapshot.epoch,
                progress_epoch,
            ) {
                SnapshotWait::Ready => return Ok(snapshot),
                SnapshotWait::TerminalFault => {
                    return Err(format!(
                        "{reason}: terminal fault prevents input progress; actor_id={}; epoch={}; tick={}; input_ack={}; cancelled_input_ack={}; fault={:?}",
                        snapshot.actor_id,
                        snapshot.epoch,
                        snapshot.state.tick,
                        snapshot.input_ack,
                        snapshot.cancelled_input_ack,
                        snapshot.fault,
                    ));
                }
                SnapshotWait::Pending => {}
            }
            if !worker.is_alive() {
                return Err(format!(
                    "{reason}: worker stopped; fault={:?}",
                    snapshot.fault
                ));
            }
            latest = Some(snapshot);
        }
        if Instant::now() >= deadline {
            let status = latest.as_ref().map(|snapshot| {
                json!({
                    "actor_id": snapshot.actor_id,
                    "epoch": snapshot.epoch,
                    "tick": snapshot.state.tick,
                    "playing": snapshot.playing,
                    "fault": snapshot.fault.as_deref().map(|fault| fault.chars().take(4096).collect::<String>()),
                    "input_ack": snapshot.input_ack,
                    "cancelled_input_ack": snapshot.cancelled_input_ack,
                    "last_step_ms": snapshot.last_step_ms,
                    "last_render_ms": snapshot.last_render_ms,
                    "result_count": snapshot.results.len(),
                })
            });
            return Err(format!(
                "Timed out: {reason}; worker_alive={}; latest_snapshot={status:?}",
                worker.is_alive()
            ));
        }
        thread::sleep(Duration::from_millis(1));
    }
}
fn wait_reply(
    worker: &mut GameWorker,
    timings: &mut ClientTimings,
    request: u64,
) -> Result<Arc<GameSnapshot>, String> {
    wait_snapshot(worker, timings, "worker command reply", |snapshot| {
        snapshot
            .results
            .iter()
            .any(|reply| reply.request == request)
    })
}
const PROBE: &str = "verification.native-worker";
const PROBE_FAILURE: &str = "native worker fixture rejected its tick";
fn initial_probe_state() -> Value {
    json!({"ticks":0,"slow_ticks":0,"burst_finished":false,"interacts":0,"aims":[]})
}
fn native_state(snapshot: &GameSnapshot) -> Result<&Value, String> {
    static EMPTY: std::sync::OnceLock<Value> = std::sync::OnceLock::new();
    match snapshot.state.module_data.get(PROBE) {
        Some(state) => Ok(state),
        None if snapshot.state.tick == 0 => Ok(EMPTY.get_or_init(initial_probe_state)),
        None => Err("Native probe state is absent after a committed tick".into()),
    }
}
fn require_native_fault(failure: Option<&str>) -> Result<(), String> {
    if failure.is_some_and(|error| error.contains(PROBE_FAILURE)) {
        Ok(())
    } else {
        Err(format!(
            "Expected native fixture failure, observed {failure:?}"
        ))
    }
}
fn snapshot_fault(snapshot: &GameSnapshot) -> Result<(), String> {
    require_native_fault(snapshot.fault.as_deref())
}
struct NativeProbe {
    root: PathBuf,
    delay_ms: u64,
}
impl module_engine_core::ExecutableSystem for NativeProbe {
    fn step(
        &mut self,
        context: &mut module_engine_core::SystemContext<'_>,
        state: &mut Value,
    ) -> Result<(), String> {
        let attempts = counter(&self.root.join("worker-started.txt")) + 1;
        let through = fs::read_to_string(self.root.join("worker-slow-through.txt"))
            .map_err(|e| e.to_string())?
            .parse::<u64>()
            .map_err(|e| e.to_string())?;
        fs::write(self.root.join("worker-started.txt"), attempts.to_string())
            .map_err(|e| e.to_string())?;
        if self.delay_ms == 240 {
            return Err(PROBE_FAILURE.into());
        }
        if !state.is_object() {
            *state = initial_probe_state();
        }
        if attempts <= through {
            thread::sleep(Duration::from_millis(self.delay_ms));
            if attempts == 1 {
                state["burst_finished"] = json!(self.root.join("worker-burst-finished").is_file());
            }
            state["slow_ticks"] = json!(state["slow_ticks"].as_u64().unwrap() + 1);
        }
        state["ticks"] = json!(state["ticks"].as_u64().unwrap() + 1);
        if context.input.interact() {
            state["interacts"] = json!(state["interacts"].as_u64().unwrap() + 1);
            state["aims"]
                .as_array_mut()
                .unwrap()
                .push(json!(context.input.aim_world()[0]));
        }
        context.game.module_data.insert(PROBE.into(), state.clone());
        Ok(())
    }
}
// Only change the delay schedule before starting a paused actor. An in-flight
// call decides whether to sleep before publishing its attempt marker.
fn slow_through(folder: &Path, last_attempt: u64) -> Result<(), String> {
    fs::write(
        folder.join("worker-slow-through.txt"),
        last_attempt.to_string(),
    )
    .map_err(|error| error.to_string())
}
fn counter(path: &Path) -> u64 {
    fs::read_to_string(path)
        .ok()
        .and_then(|text| text.parse().ok())
        .unwrap_or(0)
}
fn wait_counter(path: &Path, previous: u64) -> Result<u64, String> {
    let deadline = Instant::now() + WAIT;
    loop {
        let current = counter(path);
        if current > previous {
            ensure(
                current == previous + 1,
                "Missed the armed native system attempt",
            )?;
            return Ok(current);
        }
        ensure(
            Instant::now() < deadline,
            "Probe native system did not start",
        )?;
        thread::sleep(Duration::from_millis(1));
    }
}
fn case_folder(folder: &Path, label: &str) -> Result<PathBuf, String> {
    fs::create_dir_all(folder).map_err(|error| error.to_string())?;
    let case = folder.join(format!(
        "{label}-{}-{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(|error| error.to_string())?
            .as_nanos()
    ));
    fs::create_dir(&case).map_err(|error| error.to_string())?;
    case.canonicalize().map_err(|error| error.to_string())
}
fn probe_document(delay_ms: u64) -> GraphDocument {
    let mut document = crate::game_host::demo_document();
    let game = document.game.as_mut().unwrap();
    game.audio_cues.clear();
    for scene in game.scenes.values_mut() {
        scene.objects.retain(|entity| {
            entity
                .components
                .get("actor")
                .and_then(|actor| actor.get("team"))
                .and_then(Value::as_str)
                != Some("enemy")
        });
        for entity in &mut scene.objects {
            entity.components.remove("mesh");
        }
    }
    document.asset_manifest = Value::Null;
    let node = document
        .game
        .as_mut()
        .unwrap()
        .execution
        .stages
        .iter_mut()
        .flat_map(|stage| &mut stage.nodes)
        .find(|node| node.id == "game-controller")
        .expect("native controller fixture");
    node.module = PROBE.into();
    node.params = json!({"delay_ms":delay_ms});
    node.bindings.clear();
    document
}
fn host(
    document: GraphDocument,
    root: &Path,
    backend: &Path,
    _compile: &Path,
) -> Result<GameHost, String> {
    let mut composition = crate::host::composition_at(backend)?;
    let native_root = root.to_path_buf();
    composition.systems.register(
        module_engine_core::SystemDescriptor {
            id: PROBE.into(),
            state_schema: "native-worker/1".into(),
            components: vec![],
            ports: vec![],
            requires: vec![],
        },
        move |params| {
            let delay_ms = params["delay_ms"]
                .as_u64()
                .ok_or("Native probe delay missing")?;
            Ok(Box::new(NativeProbe {
                root: native_root.clone(),
                delay_ms,
            }))
        },
    )?;
    let animation = composition.animation.clone();
    let mut composition =
        module_engine_core::CompositionContext::new(composition.modules, composition.systems)?;
    composition.animation = animation;
    let mut document = document;
    document.engine_profile = None;
    document.engine_lock = None;
    let profile = module_engine_project::EngineProfile::new(
        "verification.native-worker",
        "1",
        module_engine_project::EngineBlueprint {
            root: document.root.clone(),
            engine: document.engine.clone(),
            shader_sources: document.shader_sources.clone(),
            default_execution: module_engine_core::GameProject::empty().execution,
            available_modules: composition.module_versions().into_keys().collect(),
        },
    )?;
    crate::engine_profiles::attach(&mut document, &composition, &profile)?;
    let mut host = GameHost::build(
        document,
        composition,
        module_engine_host::HostOptions {
            asset_root: root.into(),
            backend_root: Some(backend.into()),
            render: module_engine_host::RenderMode::Graph,
            services: module_engine_player::service_registry()?,
            services_enabled: false,
        },
        None,
    )?;
    host.set_services_enabled(false);
    Ok(host)
}
fn configure(worker: &GameWorker, timings: &mut ClientTimings) -> Result<(), String> {
    command(
        worker,
        WorkerCommand::SetViewport {
            width: 160,
            height: 90,
        },
        timings,
    )?;
    command(worker, WorkerCommand::SetPlaying(false), timings)
}

fn lifecycle(backend: &Path, compile: &Path, output: &Path) -> Result<Value, String> {
    let folder = case_folder(output, "slow-native")?;
    let marker = folder.join("worker-started.txt");
    slow_through(&folder, 1)?;
    let document = probe_document(SLOW_NATIVE_MS);
    let initial_host = host(document, &folder, backend, compile)?;
    // host() installs and pins the diagnostic system. Compare edit tokens
    // using that accepted profile, never the stock template from before setup.
    let document = initial_host.accepted_document().clone();
    let mut worker = GameWorker::spawn(initial_host, None);
    let mut timings = ClientTimings::default();
    configure(&worker, &mut timings)?;
    let initial = wait_snapshot(
        &mut worker,
        &mut timings,
        "initial real GPU frame",
        |snapshot| snapshot.frame.is_some() && !snapshot.playing,
    )?;
    ensure(
        initial.state.tick == 0,
        "Paused worker advanced the initial world",
    )?;
    let initial_epoch = initial.epoch;
    let actor_id = initial.actor_id;
    let mut newest_document = document.clone();
    newest_document.name = "Newest actor document".into();
    let mut late_document = document.clone();
    late_document.name = "Late stale actor document".into();
    command(&worker, WorkerCommand::SetPlaying(true), &mut timings)?;
    wait_counter(&marker, 0)?;
    // The native fixture announces the selected call immediately before its 80 ms sleep.
    // No Host or GPU lock is touched by the measured client path.
    let burst_started = Instant::now();
    let mut edges = vec![];
    for aim in [101., 102., 103.] {
        edges.push(
            input(
                &worker,
                ArpgInput {
                    interact: true,
                    aim_world: [aim, 0., 0.],
                    ..Default::default()
                }
                .into_input(),
                &mut timings,
            )?
            .ok_or("Pressed edge did not receive a sequence")?,
        );
    }
    for _ in 0..256 {
        let _ = poll(&mut worker, &mut timings);
    }
    let busy_client_burst_ms = millis(burst_started);
    ensure(
        busy_client_burst_ms < SLOW_NATIVE_MS as f64 * 0.75,
        format!("UI bridge waited for slow native system: {busy_client_burst_ms:.3} ms"),
    )?;
    command(
        &worker,
        WorkerCommand::UpdateDocument {
            document: Arc::new(newest_document),
            authoring: false,
            request: 802,
        },
        &mut timings,
    )?;
    command(
        &worker,
        WorkerCommand::UpdateDocument {
            document: Arc::new(late_document),
            authoring: false,
            request: 801,
        },
        &mut timings,
    )?;
    // Freeze at the boundary of the busy call. The native fixture samples the marker
    // before returning, so a fast burst after a missed call cannot pass.
    command(&worker, WorkerCommand::SetPlaying(false), &mut timings)?;
    fs::write(folder.join("worker-burst-finished"), b"done").map_err(|e| e.to_string())?;
    let busy = wait_snapshot_policy(
        &mut worker,
        &mut timings,
        "first slow step and client burst",
        Some(initial_epoch),
        |snapshot| !snapshot.playing && snapshot.state.tick > 0,
    )?;
    let first = native_state(&busy)?;
    ensure(
        busy.epoch == initial_epoch
            && busy.state.tick == 1
            && busy.fault.is_none()
            && busy.input_ack == initial.input_ack
            && busy.cancelled_input_ack == initial.cancelled_input_ack
            && first["burst_finished"].as_bool() == Some(true)
            && first["ticks"] == 1
            && first["slow_ticks"] == 1
            && first["interacts"] == 0
            && busy.last_step_ms >= SLOW_NATIVE_MS as f64 * 0.75,
        "Expected one overlapping slow step with all three inputs still queued",
    )?;
    let newest = wait_reply(&mut worker, &mut timings, 802)?;
    newest
        .results
        .iter()
        .find(|reply| reply.request == 802)
        .ok_or("No reply for the newer document")?
        .result
        .as_ref()
        .map_err(|error| format!("Newer native document rejected: {error}"))?;
    ensure(
        newest.accepted_document.name == "Newest actor document",
        "A late older document request replaced the newer pending request",
    )?;
    let obsolete_document = wait_reply(&mut worker, &mut timings, 801)?;
    ensure(
        obsolete_document
            .results
            .iter()
            .find(|reply| reply.request == 801)
            .unwrap()
            .result
            .is_err(),
        "Obsolete document token did not receive an explicit rejection",
    )?;
    let last_edge = *edges.last().unwrap();
    command(&worker, WorkerCommand::SetPlaying(true), &mut timings)?;
    let accepted = wait_snapshot_policy(
        &mut worker,
        &mut timings,
        &format!("ordered input edges committed (expected_ack={last_edge}, sequences={edges:?})"),
        Some(initial_epoch),
        |snapshot| snapshot.input_ack >= last_edge,
    )?;
    ensure(
        accepted.fault.is_none(),
        format!("Probe simulation failed: {:?}", accepted.fault),
    )?;
    let state = native_state(&accepted)?;
    ensure(
        state["interacts"] == 3,
        format!("Lost/duplicated input edges: {state}"),
    )?;
    ensure(
        state["aims"] == json!([101., 102., 103.]),
        format!("Edge aim/order changed: {state}"),
    )?;
    ensure(
        accepted.epoch == initial_epoch
            && accepted.input_ack == last_edge
            && accepted.cancelled_input_ack == initial.cancelled_input_ack
            && state["slow_ticks"] == 1,
        "Initial input ran with extra delay, cancellation or a different epoch",
    )?;
    command(&worker, WorkerCommand::SetPlaying(false), &mut timings)?;
    let paused = wait_snapshot(
        &mut worker,
        &mut timings,
        "Pause acknowledgement",
        |snapshot| !snapshot.playing,
    )?;
    thread::sleep(Duration::from_millis(130));
    let still_paused = poll(&mut worker, &mut timings).ok_or("Paused snapshot disappeared")?;
    ensure(
        still_paused.state.tick == paused.state.tick,
        "Pause allowed another simulation tick",
    )?;
    ensure(
        native_state(&still_paused)?["interacts"] == 3,
        "An input edge was replayed while paused",
    )?;

    command(
        &worker,
        WorkerCommand::Restart { request: 700 },
        &mut timings,
    )?;
    let restarted = wait_reply(&mut worker, &mut timings, 700)?;
    let reply = restarted
        .results
        .iter()
        .find(|reply| reply.request == 700)
        .unwrap();
    ensure(
        reply.kind == WorkerReplyKind::Restart && reply.result.is_ok(),
        "Restart failed",
    )?;
    ensure(
        restarted.epoch > initial_epoch && restarted.state.tick == 0,
        "Restart did not create a fresh epoch/world",
    )?;
    ensure(
        native_state(&restarted)?["ticks"] == 0 && native_state(&restarted)?["aims"] == json!([]),
        "Restart retained native system state",
    )?;

    // With Play paused, input can fill the bounded edge queue without being
    // consumed. Rejected input stays owned by the caller, then retries once.
    let mut pending = ArpgInput {
        interact: true,
        aim_world: [404., 0., 0.],
        ..Default::default()
    }
    .into_input();
    let mut queued = vec![];
    // The protocol reserves 128 pressed packets. Retry transient pointer-lock
    // contention, then confirm that the 129th packet is returned intact.
    for _ in 0..128 {
        queued.push(
            input(&worker, pending.clone(), &mut timings)?
                .ok_or("An interact edge was accepted without a sequence")?,
        );
    }
    let started = Instant::now();
    let full = worker.submit_input(pending);
    timings.input.push(millis(started));
    pending = full
        .err()
        .ok_or("Pressed-edge queue exceeded its capacity")?;
    let full_queue_restart = input(
        &worker,
        GameInput {
            restart: true,
            ..Default::default()
        },
        &mut timings,
    )?
    .ok_or("R must remain reachable when the paused input queue is full")?;
    let cancelled = wait_snapshot(
        &mut worker,
        &mut timings,
        "R cancels a full paused input queue",
        |snapshot| snapshot.epoch > restarted.epoch && snapshot.input_ack >= full_queue_restart,
    )?;
    ensure(
        cancelled.cancelled_input_ack >= *queued.last().unwrap(),
        "Restart did not acknowledge cancelled old inputs",
    )?;
    // Acknowledgement checks run the native fixture with no artificial wait.
    slow_through(&folder, 0)?;
    let retry = input(&worker, pending, &mut timings)?.ok_or("Retried edge missing sequence")?;
    command(&worker, WorkerCommand::SetPlaying(true), &mut timings)?;
    let retried = wait_snapshot_policy(
        &mut worker,
        &mut timings,
        "retained input retry",
        Some(cancelled.epoch),
        |snapshot| snapshot.input_ack >= retry,
    )?;
    ensure(
        native_state(&retried)?["interacts"] == 1
            && native_state(&retried)?["aims"] == json!([404.]),
        "Cancelled inputs leaked, or retained edge was lost/duplicated",
    )?;
    ensure(
        native_state(&retried)?["slow_ticks"] == 0,
        "Retried input ran with artificial delay",
    )?;
    command(&worker, WorkerCommand::SetPlaying(false), &mut timings)?;
    wait_snapshot(&mut worker, &mut timings, "second Pause", |snapshot| {
        !snapshot.playing
    })?;

    let before_restart_burst = counter(&marker);
    slow_through(&folder, before_restart_burst + 1)?;
    command(&worker, WorkerCommand::SetPlaying(true), &mut timings)?;
    wait_counter(&marker, before_restart_burst)?;
    let obsolete_edge = input(
        &worker,
        ArpgInput {
            interact: true,
            aim_world: [111., 0., 0.],
            ..Default::default()
        }
        .into_input(),
        &mut timings,
    )?
    .ok_or("Pre-R interact missing sequence")?;
    let restart_edge = input(
        &worker,
        GameInput {
            restart: true,
            ..Default::default()
        },
        &mut timings,
    )?
    .ok_or("R input missing sequence")?;
    let after_restart_edge = input(
        &worker,
        ArpgInput {
            interact: true,
            aim_world: [555., 0., 0.],
            ..Default::default()
        }
        .into_input(),
        &mut timings,
    )?
    .ok_or("Post-R interact missing sequence")?;
    let after_input_restart = wait_snapshot_policy(
        &mut worker,
        &mut timings,
        "R preserves later accepted input",
        Some(
            retried
                .epoch
                .checked_add(1)
                .ok_or("Restart epoch overflow")?,
        ),
        |snapshot| snapshot.epoch > retried.epoch && snapshot.input_ack >= after_restart_edge,
    )?;
    ensure(
        after_input_restart.cancelled_input_ack >= obsolete_edge
            && after_input_restart.cancelled_input_ack < after_restart_edge,
        "R cancellation swallowed input accepted after the restart edge",
    )?;
    ensure(
        native_state(&after_input_restart)?["interacts"] == 1
            && native_state(&after_input_restart)?["aims"] == json!([555.]),
        "R replayed a cancelled edge or lost/duplicated a later edge",
    )?;
    ensure(
        native_state(&after_input_restart)?["slow_ticks"] == 0,
        "Restart carried artificial delay into the new epoch",
    )?;
    command(&worker, WorkerCommand::SetPlaying(false), &mut timings)?;
    wait_snapshot(&mut worker, &mut timings, "Pause after R", |snapshot| {
        !snapshot.playing
    })?;

    let replacement_host = host(document, &folder, backend, compile)?;
    let before_busy = counter(&marker);
    slow_through(&folder, before_busy + 1)?;
    command(&worker, WorkerCommand::SetPlaying(true), &mut timings)?;
    let active_attempt = wait_counter(&marker, before_busy)?;
    let dropped = Instant::now();
    drop(worker);
    let busy_drop_ms = millis(dropped);
    ensure(
        busy_drop_ms < SLOW_NATIVE_MS as f64 * 0.75,
        format!("UI Drop waited for active simulation: {busy_drop_ms:.3} ms"),
    )?;
    let mut replacement = GameWorker::spawn(replacement_host, None);
    configure(&replacement, &mut timings)?;
    let fresh = wait_snapshot(
        &mut replacement,
        &mut timings,
        "replacement actor frame",
        |snapshot| snapshot.frame.is_some() && !snapshot.playing,
    )?;
    ensure(
        fresh.actor_id != actor_id && fresh.state.tick == 0,
        "Replacement accepted the retired actor's state",
    )?;
    let fresh_actor = fresh.actor_id;
    let until = Instant::now() + Duration::from_millis(200);
    while Instant::now() < until {
        if let Some(snapshot) = poll(&mut replacement, &mut timings) {
            ensure(
                snapshot.actor_id == fresh_actor && snapshot.state.tick == 0,
                "A stale actor presentation reached the new actor",
            )?;
        }
        thread::sleep(Duration::from_millis(1));
    }
    ensure(
        counter(&marker) == active_attempt,
        "Retired actor started another native system tick after Drop",
    )?;
    let shutdown = Instant::now();
    replacement.shutdown();
    let shutdown_dispatch_ms = millis(shutdown);
    let deadline = Instant::now() + WAIT;
    while replacement.is_alive() {
        ensure(Instant::now() < deadline, "Worker did not finish shutdown")?;
        thread::sleep(Duration::from_millis(1));
    }
    Ok(
        json!({"passed":true,"slow_native_ms":SLOW_NATIVE_MS,"actual_worker_step_ms":busy.last_step_ms,
        "busy_tick":busy.state.tick,"burst_before_return":first["burst_finished"],"initial_ack":accepted.input_ack,
        "initial_slow_ticks":state["slow_ticks"],"retry_slow_ticks":native_state(&retried)?["slow_ticks"],
        "after_restart_slow_ticks":native_state(&after_input_restart)?["slow_ticks"],
        "busy_client_burst_ms":busy_client_burst_ms,"busy_drop_ms":busy_drop_ms,"shutdown_dispatch_ms":shutdown_dispatch_ms,
        "poll":statistics(&timings.poll),"input":statistics(&timings.input),"command":statistics(&timings.command),
        "ordered_edges":edges,"bounded_queue_accepted":queued.len(),"retry_sequence":retry,"restart_input_sequence":restart_edge,"full_queue_restart_sequence":full_queue_restart,
        "initial_actor_id":actor_id,"replacement_actor_id":fresh_actor,"initial_epoch":initial_epoch,"restart_epoch":restarted.epoch,
        "pause_preserved_tick":paused.state.tick,"old_inputs_cancelled":true,
        "replacement_rejects_old_presentation":true,"late_document_token_rejected":true,"input_after_R_preserved":true,"worker_shutdown_completed":true}),
    )
}

fn fault_latch(backend: &Path, compile: &Path, output: &Path) -> Result<Value, String> {
    let folder = case_folder(output, "fault-latch")?;
    let marker = folder.join("worker-started.txt");
    slow_through(&folder, u64::MAX)?;
    let document = probe_document(240); // Native failure is explicit; no per-script timeout exists.
    let mut worker = GameWorker::spawn(host(document, &folder, backend, compile)?, None);
    let mut timings = ClientTimings::default();
    configure(&worker, &mut timings)?;
    let good = wait_snapshot(
        &mut worker,
        &mut timings,
        "fault fixture initial frame",
        |snapshot| snapshot.frame.is_some(),
    )?;
    command(&worker, WorkerCommand::SetPlaying(true), &mut timings)?;
    let failed = wait_snapshot(
        &mut worker,
        &mut timings,
        "native fixture failure",
        |snapshot| snapshot.fault.is_some(),
    )?;
    snapshot_fault(&failed)?;
    ensure(worker.is_alive(), "native system failure killed the actor")?;
    // The native fixture fault is already latched in this epoch. No further
    // acknowledgement can arrive until an explicit restart; preserve its reason.
    let diagnostic_started = Instant::now();
    let progress_error = match wait_snapshot_policy(
        &mut worker,
        &mut timings,
        "faulted acknowledgement regression",
        Some(failed.epoch),
        |snapshot| snapshot.input_ack > failed.input_ack,
    ) {
        Err(error) => error,
        Ok(_) => return Err("Latched fault unexpectedly acknowledged further input".into()),
    };
    ensure(
        diagnostic_started.elapsed() < WAIT,
        "Latched progress diagnostic consumed the outer wait",
    )?;
    ensure(
        progress_error.contains("terminal fault prevents input progress")
            && progress_error.contains("input_ack=")
            && progress_error.contains("fault=")
            && progress_error.contains(failed.fault.as_deref().unwrap()),
        format!("Progress diagnostic lost original fault/context: {progress_error}"),
    )?;

    ensure(
        failed
            .frame
            .as_ref()
            .zip(good.frame.as_ref())
            .is_some_and(|(actual, initial)| actual.rgba == initial.rgba),
        "Simulation fault discarded/replaced the last-good frame",
    )?;
    let attempts = counter(&marker);
    ensure(
        attempts == 1,
        "Fault fixture ran more than once before its failure was latched",
    )?;
    command(&worker, WorkerCommand::SetPlaying(false), &mut timings)?;
    command(&worker, WorkerCommand::SetPlaying(true), &mut timings)?;
    let until = Instant::now() + Duration::from_millis(350);
    while Instant::now() < until {
        let _ = poll(&mut worker, &mut timings);
        let _ = input(&worker, GameInput::default(), &mut timings)?;
        thread::sleep(Duration::from_millis(1));
    }
    ensure(
        counter(&marker) == attempts && worker.is_alive(),
        "Repaint/SetPlaying/input retried a latched failing native system",
    )?;
    command(
        &worker,
        WorkerCommand::Restart { request: 900 },
        &mut timings,
    )?;
    let restarted = wait_reply(&mut worker, &mut timings, 900)?;
    ensure(
        restarted
            .results
            .iter()
            .find(|reply| reply.request == 900)
            .unwrap()
            .result
            .is_ok(),
        "Faulted actor Restart failed",
    )?;
    command(&worker, WorkerCommand::SetPlaying(true), &mut timings)?;
    let retried = wait_snapshot(
        &mut worker,
        &mut timings,
        "explicit Restart retries fault",
        |snapshot| snapshot.epoch > failed.epoch && snapshot.fault.is_some(),
    )?;
    snapshot_fault(&retried)?;
    ensure(
        counter(&marker) == attempts + 1,
        "Explicit Restart did not retry exactly once",
    )?;
    ensure(
        retried.state.tick == 0,
        "Failed retry committed simulation state",
    )?;
    command(&worker, WorkerCommand::SetPlaying(false), &mut timings)?;
    wait_snapshot(
        &mut worker,
        &mut timings,
        "Pause while faulted",
        |snapshot| !snapshot.playing,
    )?;
    let restart_input = input(
        &worker,
        GameInput {
            restart: true,
            ..Default::default()
        },
        &mut timings,
    )?
    .ok_or("Fault recovery R edge missing sequence")?;
    let recovered_by_input = wait_snapshot(
        &mut worker,
        &mut timings,
        "R recovers paused fault",
        |snapshot| {
            snapshot.epoch > retried.epoch
                && snapshot.input_ack >= restart_input
                && snapshot.fault.is_none()
                && !snapshot.playing
        },
    )?;
    ensure(
        recovered_by_input.state.tick == 0 && native_state(&recovered_by_input)?["ticks"] == 0,
        "R did not reset failed native system state while paused",
    )?;
    command(&worker, WorkerCommand::SetPlaying(true), &mut timings)?;
    let input_retried = wait_snapshot(
        &mut worker,
        &mut timings,
        "R permits exactly one fault retry",
        |snapshot| snapshot.epoch == recovered_by_input.epoch && snapshot.fault.is_some(),
    )?;
    snapshot_fault(&input_retried)?;
    ensure(
        counter(&marker) == attempts + 2,
        "R recovery did not retry the failed code exactly once",
    )?;
    worker.shutdown();
    let deadline = Instant::now() + WAIT;
    while worker.is_alive() {
        ensure(
            Instant::now() < deadline,
            "Faulted worker did not shut down",
        )?;
        thread::sleep(Duration::from_millis(1));
    }
    Ok(
        json!({"passed":true,"native_delay_ms":240,"native_failure_latched":true,"failure":failed.fault,
        "attempts_before_restart":attempts,"attempts_after_command_restart":attempts+1,"attempts_after_input_restart":counter(&marker),"last_good_frame_retained":true,
        "paused_R_recovered_fault":true,"repaint_and_set_playing_did_not_retry":true,"actor_survived_fault":true,"poll":statistics(&timings.poll)}),
    )
}

/// Run isolated native probe game data against the selected Full backend.
/// The source project and its authored data/assets are never overwritten.
pub fn run(source: &Path, output: &Path) -> Result<Value, String> {
    let source_hash = module_engine_project::hash_file(source)?;
    let document = crate::project::read(source)?;
    let distribution = crate::distribution::detect(source, &document, None)?;
    ensure(
        distribution.can_author_engine(),
        "Worker verification requires a complete Full source package",
    )?;
    let compile = distribution.native_root()?;
    let started = Instant::now();
    let performance = lifecycle(&distribution.package_root, &compile, output)?;
    let fault = fault_latch(&distribution.package_root, &compile, output)?;
    ensure(
        module_engine_project::hash_file(source)? == source_hash,
        "Worker verification changed the supplied project",
    )?;
    let report = json!({"passed":true,"lifecycle_and_client_performance":performance,"fault_latch":fault,
        "elapsed_ms":millis(started),"source_project_unchanged":true,
        "measurement_scope":"Actual GameWorker/GameHost, real 80 ms native system on busy calls, no artificial wait for retried or post-restart input, Vulkan frames 160x90. Timings measure dispatch/poll client calls while the owner thread is busy. Host construction, native/DXC preparation, eframe drawing, display latency and vsync are outside client-call timings; this is not an FPS measurement.",
        "fixture":"Separate folders with player/obstacles from the demo, no enemies/audio/imported meshes; native fixtures only write their own attempt marker. Interactive game content is unchanged."});
    fs::create_dir_all(output).map_err(|error| error.to_string())?;
    fs::write(
        output.join("game-worker-report.json"),
        serde_json::to_vec_pretty(&report).map_err(|error| error.to_string())?,
    )
    .map_err(|error| error.to_string())?;
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn native_fault_acceptance_rejects_other_failures() {
        require_native_fault(Some(PROBE_FAILURE)).unwrap();
        assert!(require_native_fault(Some("other failure")).is_err());
        assert!(require_native_fault(None).is_err());
    }
    #[test]
    fn progress_wait_preserves_ready_fault_and_restart_boundaries() {
        // An already satisfied fault/recovery predicate wins, preserving negative controls.
        assert_eq!(snapshot_wait(true, true, 2, Some(2)), SnapshotWait::Ready);
        // A latched fault in the target epoch cannot acknowledge a further input.
        assert_eq!(
            snapshot_wait(false, true, 2, Some(2)),
            SnapshotWait::TerminalFault
        );
        assert_eq!(
            snapshot_wait(false, true, 3, Some(2)),
            SnapshotWait::TerminalFault
        );
        // An old epoch's fault must not reject an in-flight explicit restart.
        assert_eq!(
            snapshot_wait(false, true, 1, Some(2)),
            SnapshotWait::Pending
        );
        assert_eq!(
            snapshot_wait(false, false, 2, Some(2)),
            SnapshotWait::Pending
        );
        // Generic waits (including expected faults) retain their original policy.
        assert_eq!(snapshot_wait(false, true, 2, None), SnapshotWait::Pending);
        assert_eq!(snapshot_wait(true, false, 2, Some(2)), SnapshotWait::Ready);
    }
    fn backend() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../..")
            .canonicalize()
            .unwrap()
    }
    #[test]
    fn worker_slow_native_client_stays_nonblocking_and_preserves_edges_lifecycle() {
        crate::requires_editor_vulkan!();
        let backend = backend();
        let report = lifecycle(&backend, &backend, &backend.join(".work/worker-tests")).unwrap();
        eprintln!("{}", serde_json::to_string_pretty(&report).unwrap());
    }
    #[test]
    fn worker_fault_latches_without_retry_until_explicit_restart() {
        crate::requires_editor_vulkan!();
        let backend = backend();
        let report = fault_latch(&backend, &backend, &backend.join(".work/worker-tests")).unwrap();
        eprintln!("{}", serde_json::to_string_pretty(&report).unwrap());
    }
}
