//! Standalone experimental Game; neither production Player nor Editor runtime.
#![recursion_limit = "512"]
mod core;
mod network;
mod recovery;
use core::{GameCore, GameScenario};
use module_engine_rust_p2::{Snapshot, runner, transport::Pipe};
use network::{Frame, Server};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    fs::OpenOptions,
    io::{BufRead, Write},
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::{Duration, Instant},
};

struct Config {
    mode: String,
    instances: usize,
    ticks: u64,
    warmup: u64,
    hz: u64,
    gate: bool,
    trace: bool,
    reject_at: u64,
    token: String,
    game_id: String,
    timeout_ms: u64,
    recovery: Option<recovery::Config>,
}
fn required_u64(v: &Value, key: &str) -> Result<u64, String> {
    v[key]
        .as_u64()
        .ok_or_else(|| format!("missing/invalid {key}"))
}
impl Config {
    fn read(path: &std::path::Path) -> Result<Self, String> {
        if !path.is_absolute() {
            return Err("config path must be absolute".into());
        }
        let bytes = std::fs::read(path).map_err(|e| e.to_string())?;
        if bytes.len() > 8192 {
            return Err("config exceeds bound".into());
        }
        let v: Value = serde_json::from_slice(&bytes).map_err(|e| e.to_string())?;
        let mode = v["mode"]
            .as_str()
            .filter(|v| ["standalone", "sync", "async"].contains(v))
            .ok_or("invalid mode")?
            .to_owned();
        let instances = required_u64(&v, "instances")? as usize;
        let ticks = required_u64(&v, "ticks")?;
        let warmup = required_u64(&v, "warmup")?;
        let hz = required_u64(&v, "hz")?;
        let timeout_ms = required_u64(&v, "timeout_ms")?;
        let gate = v["gate"].as_bool().ok_or("gate must be bool")?;
        let trace = v["trace"].as_bool().ok_or("trace must be bool")?;
        let reject_at = required_u64(&v, "reject_at")?;
        let hex = |key: &str, n: usize| -> Result<String, String> {
            let s = v[key].as_str().ok_or_else(|| format!("invalid {key}"))?;
            if s.len() != n || !s.bytes().all(|b| b.is_ascii_hexdigit()) {
                return Err(format!("invalid {key}"));
            }
            Ok(s.to_owned())
        };
        if ![8, 32].contains(&instances)
            || ticks == 0
            || ticks > 100_000
            || warmup > 10_000
            || ![0, 60].contains(&hz)
            || !(100..=600_000).contains(&timeout_ms)
            || reject_at > ticks + warmup
            || (trace && ticks + warmup > 4096)
        {
            return Err("configuration exceeds prototype bounds".into());
        }
        let recovery = v.get("recovery").map(recovery::Config::parse).transpose()?;
        if recovery.is_some() && mode != "async" {
            return Err("recovery requires async mode".into());
        }
        if recovery.is_some() && gate {
            return Err("recovery uses handoff stdin; gate must be false".into());
        }
        Ok(Self {
            mode,
            instances,
            ticks,
            warmup,
            hz,
            gate,
            trace,
            reject_at,
            token: hex("token", 64)?,
            game_id: hex("game_id", 32)?,
            timeout_ms,
            recovery,
        })
    }
}
fn no_query(_: Value) -> Result<Value, String> {
    Err("unexpected query".into())
}
fn hash_row(h: &mut Sha256, v: &Value) -> Result<(), String> {
    let bytes = serde_json::to_vec(v).map_err(|e| e.to_string())?;
    h.update((bytes.len() as u64).to_le_bytes());
    h.update(bytes);
    Ok(())
}
#[derive(Default)]
struct Produced {
    state_ns: Vec<u128>,
    image_ns: Vec<u128>,
    state_bytes: u64,
    image_bytes: u64,
}
fn state_frame(
    game: &GameCore,
    c: &Config,
    server: &Server,
    last_applied: u64,
    p: &mut Produced,
) -> Result<(), String> {
    let shared = &server.shared;
    let session = shared.session.load(Ordering::Acquire);
    if session == 0 {
        return Ok(());
    }
    let start = Instant::now();
    let image = shared.image.load(Ordering::Acquire);
    let header = json!({"op":"state","game_id":c.game_id,"session":session,"tick":game.tick(),
        "revision":game.revision,"paused":game.paused,"speed":game.speed(),"last_applied":last_applied,
        "world":game.world,"frame_len":if image{core::FRAME_BYTES}else{0}});
    // Charge actual serialization, not only JSON Value construction, to production.
    let mut serialized = serde_json::to_vec(&header).map_err(|e| e.to_string())?;
    p.state_bytes += serialized.len() as u64 + 1;
    serialized.push(b'\n');
    p.state_ns.push(start.elapsed().as_nanos());
    let rgba = if image {
        let t = Instant::now();
        let rgba = game.rgba();
        p.image_ns.push(t.elapsed().as_nanos());
        p.image_bytes += rgba.len() as u64;
        rgba
    } else {
        vec![]
    };
    network::publish(
        shared,
        Frame {
            session,
            header: serialized,
            rgba,
        },
    );
    Ok(())
}
fn apply_commands(
    game: &mut GameCore,
    server: &Server,
    commands: &mut Vec<Value>,
    last: &mut u64,
    recovery: &mut Option<recovery::Recovery>,
) -> Result<(), String> {
    for command in server.commands.try_iter().take(network::COMMAND_CAPACITY) {
        let applying = Instant::now();
        let before_revision = game.revision;
        match command.kind.as_str() {
            "pause" => game.set_paused(true),
            "resume" => game.set_paused(false),
            "speed" => game
                .set_speed(command.speed.expect("admitted speed"))
                .expect("validated speed"),
            _ => unreachable!("admitted kind"),
        }
        // Even an explicit no-op is an applied command revision, independently of a game tick.
        if game.revision == before_revision {
            game.revision += 1;
        }
        *last = command.seq;
        let applied = Instant::now();
        let result = json!({"op":"result","seq":command.seq,"tick":game.tick(),"revision":game.revision,"paused":game.paused,"speed":game.speed()});
        if let Some(store) = recovery {
            let ledger = server.shared.ledger.lock().expect("ledger");
            store.save(game, &ledger, *last, Some((command.seq, &result)))?;
            drop(ledger);
            // Deliberate opt-in fault after durable commit and before publishing its ACK.
            store.crash_after_durable_command(command.seq);
        }
        let submitted = {
            let mut ledger = server.shared.ledger.lock().expect("ledger");
            let entry = ledger
                .entries
                .get_mut(&command.seq)
                .expect("reserved admission");
            entry.result = Some(result);
            entry.submitted
        };
        commands.push(json!({
            "seq":command.seq,"kind":command.kind,"tick":game.tick(),
            "revision":game.revision,"paused":game.paused,"speed":game.speed(),
            "submission_to_apply_ns":applied.duration_since(submitted).as_nanos(),
            "apply_ns":applied.duration_since(applying).as_nanos()
        }));
        server.shared.refresh.store(true, Ordering::Release);
    }
    Ok(())
}
fn run(c: Config) -> Result<(), String> {
    let result_path = std::env::current_dir()
        .map_err(|e| e.to_string())?
        .join("result.json");
    if result_path.exists() {
        return Err("refusing existing result.json".into());
    }
    let mut game = GameCore::new(c.instances, 1)?;
    let mut recovery = c
        .recovery
        .clone()
        .map(|config| recovery::Recovery::open(config, &c.game_id, c.instances, &mut game))
        .transpose()?;
    let mut initial_last = 0;
    if let Some(store) = &mut recovery {
        initial_last = store.last_applied;
        let ledger = std::mem::take(&mut store.restored_ledger);
        store.save(&game, &ledger, initial_last, None)?;
        store.restored_ledger = ledger;
    }
    let mut pipe = if c.mode == "sync" {
        let mut pipe = Pipe::spawn(
            &std::env::current_exe().map_err(|e| e.to_string())?,
            "--native",
        )?;
        let ready = pipe.call(json!({"op":"init","config":game.config}), &mut no_query)?;
        if ready["ready"] != true {
            return Err("native child did not initialize".into());
        }
        Some(pipe)
    } else {
        None
    };
    let mut server = if c.mode == "async" {
        if let Some(store) = &mut recovery {
            Some(Server::start_restored(
                c.game_id.clone(),
                c.token.clone(),
                c.recovery.as_ref().expect("config").port,
                store.session_floor,
                std::mem::take(&mut store.restored_ledger),
            )?)
        } else {
            Some(Server::start(c.game_id.clone(), c.token.clone())?)
        }
    } else {
        None
    };
    let ready = json!({"op":"ready","pid":std::process::id(),"game_id":c.game_id,"port":server.as_ref().map(|v|v.port).unwrap_or(0),"child_pid":pipe.as_ref().map(|v|v.pid())});
    println!("{}", ready);
    std::io::stdout().flush().map_err(|e| e.to_string())?;
    let go = Arc::new(AtomicBool::new(!c.gate));
    let handoff = Arc::new(AtomicBool::new(false));
    if recovery.is_some() {
        let handoff = handoff.clone();
        thread::spawn(move || {
            for line in std::io::stdin().lock().lines() {
                match line {
                    Ok(line) if line == "handoff" => {
                        handoff.store(true, Ordering::Release);
                        break;
                    }
                    Ok(_) => {}
                    Err(_) => break,
                }
            }
        });
    }
    if c.gate {
        let go = go.clone();
        thread::spawn(move || {
            let mut line = String::new();
            if std::io::stdin().lock().read_line(&mut line).is_ok() && line == "go\n" {
                go.store(true, Ordering::Release);
            }
        });
    }
    let start = Instant::now();
    let wall_cap = Duration::from_millis(c.timeout_ms);
    let mut next_due = Instant::now();
    let mut previous: Option<Instant> = None;
    let (mut inputs, mut outcomes) = (Sha256::new(), Sha256::new());
    let (mut samples, mut intervals) = (vec![], vec![]);
    let (mut trace, mut commands) = (vec![], vec![]);
    let mut produced = Produced::default();
    let mut last_applied = initial_last;
    let mut attempts = 0u64;
    let mut timed_out = false;
    while attempts < c.ticks + c.warmup {
        if start.elapsed() >= wall_cap {
            timed_out = true;
            break;
        }
        if let Some(s) = &server {
            apply_commands(
                &mut game,
                s,
                &mut commands,
                &mut last_applied,
                &mut recovery,
            )?;
            if s.shared.refresh.swap(false, Ordering::AcqRel) {
                state_frame(&game, &c, s, last_applied, &mut produced)?;
            }
        }
        if handoff.load(Ordering::Acquire) {
            break;
        }
        if !go.load(Ordering::Acquire) || game.paused {
            next_due = Instant::now();
            thread::sleep(Duration::from_millis(1));
            continue;
        }
        if c.hz == 60 && Instant::now() < next_due {
            thread::sleep(
                next_due
                    .saturating_duration_since(Instant::now())
                    .min(Duration::from_millis(1)),
            );
            continue;
        }
        attempts += 1;
        let absolute_attempt = if recovery.is_some() {
            game.attempts + 1
        } else {
            attempts
        };
        let mut input = core::input(absolute_attempt);
        if absolute_attempt == c.reject_at {
            input["late_failure"] = json!(true);
        }
        let begin = Instant::now();
        let snapshot = if let Some(p) = &mut pipe {
            let value = p.call(
                json!({"op":"tick","seq":attempts,"input":input}),
                &mut no_query,
            )?;
            let snapshot: Snapshot = serde_json::from_value(value).map_err(|e| e.to_string())?;
            game.attempts += 1;
            if snapshot.accepted {
                game.world = snapshot.world.clone();
                game.states = snapshot.states.clone();
                game.revision += 1;
            }
            snapshot
        } else {
            game.advance(&input)
        };
        if let Some(store) = &mut recovery {
            let ledger = server
                .as_ref()
                .expect("recovery server")
                .shared
                .ledger
                .lock()
                .expect("ledger");
            store.save(&game, &ledger, last_applied, None)?;
            drop(ledger);
            if snapshot.accepted {
                recovery::recovery_debug_probe(game.tick(), game.revision);
            }
        }
        if let Some(s) = &server {
            state_frame(&game, &c, s, last_applied, &mut produced)?;
        }
        let complete = Instant::now();
        if snapshot.accepted {
            if let Some(s) = &server {
                s.shared
                    .completed_tick
                    .store(game.tick(), Ordering::Release);
                if s.shared.socket_blocked.load(Ordering::Acquire) {
                    s.shared
                        .stats
                        .tick_while_blocked
                        .fetch_add(1, Ordering::Relaxed);
                }
            }
        }
        if attempts > c.warmup && snapshot.accepted {
            samples.push(complete.duration_since(begin).as_nanos());
            if let Some(prior) = previous {
                intervals.push(complete.duration_since(prior).as_nanos());
            }
            previous = Some(complete);
        }
        // Proof outside the clean tick: include every warmup and rejected attempt.
        hash_row(&mut inputs, &input)?;
        hash_row(
            &mut outcomes,
            &serde_json::to_value(&snapshot).map_err(|e| e.to_string())?,
        )?;
        if c.trace {
            trace.push(
                json!({"attempt":attempts,"input":input,"snapshot":snapshot,"tick":game.tick()}),
            );
        }
        if c.hz == 60 {
            next_due += Duration::from_nanos(1_000_000_000 / 60);
        }
    }
    let elapsed = start.elapsed().as_nanos();
    let mut admission_count = 0;
    let mut final_command_count = 0;
    let mut shutdown_ns = 0;
    if let Some(s) = &server {
        let shutdown_start = Instant::now();
        // Atomically close admission before draining. Any command that got
        // accepted while the last tick was finishing is now owned by Game.
        s.close_admission();
        let before = commands.len();
        apply_commands(
            &mut game,
            s,
            &mut commands,
            &mut last_applied,
            &mut recovery,
        )?;
        final_command_count = commands.len() - before;
        let ledger = s.shared.ledger.lock().expect("ledger");
        admission_count = ledger.entries.len();
        if ledger.entries.values().any(|entry| entry.result.is_none()) {
            return Err("accepted command missing final result".into());
        }
        drop(ledger);
        if final_command_count > 0 {
            state_frame(&game, &c, s, last_applied, &mut produced)?;
        }
        shutdown_ns = shutdown_start.elapsed().as_nanos();
    }
    let mut sync_bytes = 0u64;
    let mut sync_waits = 0u128;
    if let Some(p) = &mut pipe {
        sync_bytes = p.bytes;
        sync_waits = p.waits_ns;
        p.shutdown()?;
    }
    if let Some(s) = &mut server {
        s.stop();
    }
    let (sent, received, frames, replaced, peak) = if let Some(s) = &server {
        let st = &s.shared.stats;
        (
            st.sent.load(Ordering::Relaxed),
            st.received.load(Ordering::Relaxed),
            st.frames.load(Ordering::Relaxed),
            st.replaced.load(Ordering::Relaxed),
            st.peak_pending.load(Ordering::Relaxed),
        )
    } else {
        (0, 0, 0, 0, 0)
    };
    let socket_telemetry = if let Some(s) = &server {
        let st = &s.shared.stats;
        let count = st.write_would_block.load(Ordering::Relaxed);
        json!({"write_would_block":count,"partial_writes":st.partial_writes.load(Ordering::Relaxed),
            "tick_while_blocked":st.tick_while_blocked.load(Ordering::Relaxed),
            "first_would_block_tick":if count>0{Some(st.first_would_block_tick.load(Ordering::Relaxed))}else{None},
            "last_would_block_tick":if count>0{Some(st.last_would_block_tick.load(Ordering::Relaxed))}else{None}})
    } else {
        json!({"write_would_block":0,"partial_writes":0,"tick_while_blocked":0,"first_would_block_tick":null,"last_would_block_tick":null})
    };
    let result = json!({"mode":c.mode,"game_id":c.game_id,"pid":std::process::id(),"ticks":c.ticks,"warmup":c.warmup,"hz":c.hz,
        "attempts":attempts,"final_tick":game.tick(),"paused":game.paused,"speed":game.speed(),"elapsed_ns":elapsed,
        "input_sha256":format!("{:x}",inputs.finalize()),"outcome_sha256":format!("{:x}",outcomes.finalize()),
        "samples_ns":samples,"intervals_ns":intervals,"state_ns":produced.state_ns,"image_ns":produced.image_ns,
        "state_bytes":produced.state_bytes,"image_bytes":produced.image_bytes,"sent_bytes":sent,"received_bytes":received,
        "frames":frames,"replaced":replaced,"peak_pending":peak,"capacity":1,"max_io_inflight":1,
        "write_would_block":socket_telemetry["write_would_block"],"partial_writes":socket_telemetry["partial_writes"],
        "tick_while_blocked":socket_telemetry["tick_while_blocked"],
        "first_would_block_tick":socket_telemetry["first_would_block_tick"],"last_would_block_tick":socket_telemetry["last_would_block_tick"],
        "blocked_counter_scope":"accepted step completions after a socket write WouldBlock and before any subsequent successful write, disconnect or client replacement; atomic counters only on simulation thread",
        "commands":commands,"trace":trace,"timed_out":timed_out,"success":!timed_out,
        "recovery":recovery.as_ref().map(|r|json!({"restored":r.restored,"initial_tick":r.initial_tick,"initial_revision":r.initial_revision,"session_floor":r.session_floor,"publications":r.publications,"code_id":recovery::CODE_ID,"motion_gain":recovery::MOTION_GAIN,"absolute_attempts":game.attempts})),
        "handoff":handoff.load(Ordering::Acquire),
        "final_world":game.world,"final_rgba_sha256":format!("{:x}",Sha256::digest(game.rgba())),
        "sync_total_bytes":sync_bytes,"sync_waits_ns":sync_waits,
        "sync_counter_scope":"P2 Pipe aggregate request+reply bytes excluding final shutdown; TCP sent/received only for async",
        "production_scope":"state/image generation through latest mailbox inside tick; IO separately; refresh frames while paused counted in state/image arrays",
        "input_convention":"1-based attempt; axis alternates sign each 30 attempts; pulse attempt modulo 7; length-prefixed canonical JSON SHA256",
        "command_queue_capacity":network::COMMAND_CAPACITY,"ledger_capacity":network::LEDGER_CAPACITY,
        "admitted_commands":admission_count,"final_drain_commands":final_command_count,"final_game_drain_ns":shutdown_ns,
        "final_io_drain_limit_ms":100,"shutdown_admission_closed":true,
        "shutdown_scope":"admission closed atomically with ledger; all admitted commands applied by Game before IO stops; bounded 100ms control drain, stalled-client results retained in result.json"});
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(result_path)
        .map_err(|e| e.to_string())?;
    serde_json::to_writer(&mut file, &result).map_err(|e| e.to_string())?;
    file.flush().map_err(|e| e.to_string())?;
    if timed_out {
        Err("game wall cap reached (not success)".into())
    } else {
        Ok(())
    }
}
fn main() {
    let args = std::env::args().skip(1).collect::<Vec<_>>();
    let result = if args == ["--native"] {
        runner::native(&GameScenario)
    } else if args.len() == 2 && args[0] == "--game" {
        Config::read(&PathBuf::from(&args[1])).and_then(run)
    } else if args.len() == 2 && args[0] == "--recovery-inspect" {
        Config::read(&PathBuf::from(&args[1])).and_then(|c|{
            let config=c.recovery.ok_or("recovery config required")?;
            let payload=recovery::inspect(&config,&c.game_id,c.instances)?;
            println!("{}",json!({"compatible":true,"tick":payload["world"]["tick"],"revision":payload["revision"],"code_id":recovery::CODE_ID,"motion_gain":recovery::MOTION_GAIN}));Ok(())
        })
    } else {
        Err("usage: Game --game <absolute config.json> | --native".into())
    };
    if let Err(error) = result {
        eprintln!("Game: {error}");
        std::process::exit(1);
    }
}
