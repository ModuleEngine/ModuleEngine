use crate::{
    Effect, Scenario, Snapshot, local_tick,
    transport::{Pipe, emit, worker},
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{io::BufRead, time::Instant};
fn no_query(_: Value) -> Result<Value, String> {
    Err("Unexpected query".into())
}
fn tree_cpu(pipes: &mut [Pipe]) -> Result<Vec<u64>, String> {
    let mut values = vec![];
    for pipe in pipes {
        let reply = pipe.call(json!({"op":"cpu"}), &mut no_query)?;
        values.push(
            reply["cpu_100ns"]
                .as_u64()
                .ok_or("Missing child CPU counter")?,
        );
    }
    values.push(crate::cpu::current_100ns()?);
    Ok(values)
}
pub fn native(s: &dyn Scenario) -> Result<(), String> {
    let mut config = Value::Null;
    let mut world = Value::Null;
    let mut states = vec![];
    let mut sequence = 0;
    for line in std::io::stdin().lock().lines() {
        let r: Value =
            serde_json::from_str(&line.map_err(|e| e.to_string())?).map_err(|e| e.to_string())?;
        match r["op"].as_str() {
            Some("shutdown") => return Ok(()),
            Some("cpu") => emit(&json!({"cpu_100ns":crate::cpu::current_100ns()?}))?,
            Some("init") => {
                config = r["config"].clone();
                world = s.world(&config);
                states = (0..config["instances"].as_u64().ok_or("instances")? as usize)
                    .map(|id| s.state(id, &config))
                    .collect();
                emit(&json!({"ready":true}))?;
            }
            Some("tick") => {
                if r["seq"].as_u64() != Some(sequence + 1) {
                    return Err("Wrong sequence".into());
                }
                sequence += 1;
                let result = local_tick(s, &world, &states, &r["input"], &config);
                world = result.world.clone();
                states = result.states.clone();
                emit(&serde_json::to_value(result).map_err(|e| e.to_string())?)?;
            }
            _ => return Err("Unknown native operation".into()),
        }
    }
    Ok(())
}
fn distributed(
    s: &dyn Scenario,
    pipes: &mut [Pipe],
    shared: bool,
    batch: bool,
    seq: u64,
    world: &Value,
    states: &[Value],
    input: &Value,
    config: &Value,
) -> Result<Snapshot, String> {
    for pipe in pipes.iter_mut() {
        pipe.call(json!({"op":"begin","seq":seq}), &mut no_query)?;
    }
    let mut w = world.clone();
    let mut st = states.to_vec();
    let (mut commands, mut events, mut outputs) = (vec![], vec![], vec![]);
    let mut failure = None;
    if batch && !pipes.is_empty() {
        let mut query = |q| s.query(&w, &q);
        let response = pipes[0].call(
            json!({"op":"batch","seq":seq,"world":world,"input":input}),
            &mut query,
        )?;
        if response["seq"].as_u64() != Some(seq) {
            return Err("Stale batch reply".into());
        }
        failure = response["error"].as_str().map(str::to_owned);
        if failure.is_none() {
            st = serde_json::from_value(response["states"].clone()).map_err(|e| e.to_string())?;
            commands =
                serde_json::from_value(response["commands"].clone()).map_err(|e| e.to_string())?;
            events =
                serde_json::from_value(response["events"].clone()).map_err(|e| e.to_string())?;
            outputs =
                serde_json::from_value(response["outputs"].clone()).map_err(|e| e.to_string())?;
            s.apply(&mut w, &commands)?;
        }
    }
    for id in 0..if batch { 0 } else { states.len() } {
        let view = s.view(&w, id, config);
        let mut query = |q| s.query(&w, &q);
        let response = pipes[if shared { 0 } else { id }].call(
            json!({"op":"step","seq":seq,"id":id,"view":view,"input":input}),
            &mut query,
        )?;
        if response["seq"].as_u64() != Some(seq) || response["id"].as_u64() != Some(id as u64) {
            return Err("Stale or cross-instance reply".into());
        }
        if let Some(e) = response["error"].as_str() {
            failure = Some(e.into());
            break;
        }
        let e: Effect =
            serde_json::from_value(response["effect"].clone()).map_err(|e| e.to_string())?;
        s.apply(&mut w, &e.commands)?;
        st[id] = e.state;
        commands.extend(e.commands);
        events.extend(e.events);
        outputs.extend(e.outputs);
    }
    if failure.is_none() {
        s.finish(&mut w)?;
        if input["late_failure"] == true {
            failure = Some("late_failure".into())
        }
    }
    for pipe in pipes.iter_mut() {
        pipe.call(
            json!({"op":if failure.is_some(){"abort"}else{"commit"},"seq":seq}),
            &mut no_query,
        )?;
    }
    if let Some(e) = failure {
        return Ok(Snapshot {
            world: world.clone(),
            states: states.to_vec(),
            frame: s.frame(world, states),
            commands: vec![],
            events: vec![],
            outputs: vec![],
            accepted: false,
            error: Some(e),
        });
    }
    Ok(Snapshot {
        frame: s.frame(&w, &st),
        world: w,
        states: st,
        commands,
        events,
        outputs,
        accepted: true,
        error: None,
    })
}
pub fn run(s: &dyn Scenario, args: &[String]) -> Result<(), String> {
    let config: Value =
        serde_json::from_slice(&std::fs::read(&args[2]).map_err(|e| e.to_string())?)
            .map_err(|e| e.to_string())?;
    let mode = &args[3];
    let ticks = args[4].parse::<usize>().map_err(|e| e.to_string())?;
    let warmup = config["warmup"].as_u64().unwrap_or(30) as usize;
    let observed = args[5] == "observed";
    let count = config["instances"].as_u64().ok_or("instances")? as usize;
    if ![0, 1, 8, 32].contains(&count) {
        return Err("Unsupported scale".into());
    }
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let startup = Instant::now();
    let mut pipes = vec![];
    let shared = mode == "shared" || mode == "array-worker";
    let mut world = s.world(&config);
    let mut states = (0..count)
        .map(|id| s.state(id, &config))
        .collect::<Vec<_>>();
    match mode.as_str() {
        "separate" | "shared" | "array-worker" => {
            for i in 0..if shared && count > 0 { 1 } else { count } {
                let mut p = Pipe::spawn(&exe, "--worker")?;
                let ids = if shared {
                    (0..count).collect::<Vec<_>>()
                } else {
                    vec![i]
                };
                p.call(
                    json!({"op":"init","ids":ids,"config":config}),
                    &mut no_query,
                )?;
                pipes.push(p);
            }
        }
        "native-process" => {
            let mut p = Pipe::spawn(&exe, "--native")?;
            p.call(json!({"op":"init","config":config}), &mut no_query)?;
            pipes.push(p);
        }
        "standalone" => {}
        _ => return Err("Unknown topology".into()),
    }
    let startup_ns = startup.elapsed().as_nanos();
    let pids = pipes.iter().map(Pipe::pid).collect::<Vec<_>>();
    emit(&json!({"started":true,"driver":std::process::id(),"children":pids}))?;
    let mut start_line = String::new();
    std::io::stdin()
        .read_line(&mut start_line)
        .map_err(|e| e.to_string())?;
    if start_line.trim() != "go" {
        return Err("Missing measurement start handshake".into());
    }
    let mut samples = vec![];
    let mut rejected_samples = vec![];
    let mut rows = vec![];
    let mut tick_proofs = vec![];
    let mut cpu_start = None;
    let mut last = None;
    for index in 0..warmup + ticks + 1 {
        if index == warmup {
            cpu_start = Some(tree_cpu(&mut pipes)?);
        }
        let seq = index as u64 + 1;
        let input = config
            .get("inputs")
            .and_then(|v| v.as_array())
            .and_then(|v| v.get(index % v.len().max(1)))
            .cloned()
            .unwrap_or(json!({"late_failure":index==warmup+ticks/2}));
        let before_world = observed.then(|| world.clone());
        let before_states = observed.then(|| states.clone());
        let t = Instant::now();
        let result = match mode.as_str() {
            "separate" | "shared" | "array-worker" => distributed(
                s,
                &mut pipes,
                shared,
                mode == "array-worker",
                seq,
                &world,
                &states,
                &input,
                &config,
            )?,
            "native-process" => serde_json::from_value(
                pipes[0].call(json!({"op":"tick","seq":seq,"input":input}), &mut no_query)?,
            )
            .map_err(|e| e.to_string())?,
            _ => local_tick(s, &world, &states, &input, &config),
        };
        // The measured boundary includes the canonical snapshot becoming available.
        let encoded = serde_json::to_vec(&result.frame).map_err(|e| e.to_string())?;
        std::hint::black_box(&encoded);
        let elapsed = t.elapsed().as_nanos();
        // This proof covers the complete canonical input/result, not a reduced
        // counter. Hashing is outside the clean timing boundary and retained
        // independently of the bounded full-frame observation checkpoints.
        let canonical = serde_json::to_vec(&json!({"input":input,"result":result}))
            .map_err(|e| e.to_string())?;
        tick_proofs.push(json!({"seq":seq,"accepted":result.accepted,"tick":result.world["tick"],"bytes":canonical.len(),"sha256":format!("{:x}",Sha256::digest(&canonical))}));
        if !result.accepted
            && (result.world != world
                || result.states != states
                || !result.commands.is_empty()
                || !result.events.is_empty()
                || !result.outputs.is_empty())
        {
            return Err("Rollback violated".into());
        }
        if index >= warmup {
            if result.accepted {
                samples.push(elapsed);
            } else {
                rejected_samples.push(elapsed);
            }
            if observed
                && (config["trace_full"] == true
                    || [
                        warmup,
                        warmup + ticks / 2 - 1,
                        warmup + ticks / 2,
                        warmup + ticks / 2 + 1,
                        warmup + ticks,
                    ]
                    .contains(&index))
            {
                rows.push(json!({"seq":seq,"input":input,"before":{"world":before_world,"state":before_states},"after":{"world":result.world,"state":result.states},"accepted":result.accepted,"commands":result.commands,"events":result.events,"outputs":result.outputs}));
            }
        }
        world = result.world.clone();
        states = result.states.clone();
        last = Some(result);
    }
    let cpu_end = tree_cpu(&mut pipes)?;
    let cpu_start = cpu_start.ok_or("Missing CPU start")?;
    let cpu_deltas = cpu_start
        .iter()
        .zip(cpu_end.iter())
        .map(|(a, b)| b.checked_sub(*a).ok_or("CPU counter decreased"))
        .collect::<Result<Vec<_>, _>>()?;
    let cpu_tree_100ns = cpu_deltas.iter().sum::<u64>();
    let max_request = pipes.iter().map(|p| p.max_request_bytes).max().unwrap_or(0);
    let max_reply = pipes.iter().map(|p| p.max_reply_bytes).max().unwrap_or(0);
    let bytes = pipes.iter().map(|p| p.bytes).sum::<u64>();
    let waits = pipes.iter().map(|p| p.waits_ns).sum::<u128>();
    for p in &mut pipes {
        p.shutdown()?;
    }
    emit(
        &json!({"schema":"moduleengine.rust-p2.result.v1","prototype":true,"mode":mode,"config":config,"observer":observed,"startup_ns":startup_ns,"samples_ns":samples,"tick_proofs":tick_proofs,"rejected_samples_ns":rejected_samples,"rows":rows,"last":last,"process":{"driver":std::process::id(),"children":pids},"cpu_tree_100ns":cpu_tree_100ns,"cpu_process_deltas_100ns":cpu_deltas,"cpu_scope":"OS-accounted driver+children after warmup, includes proof hashing/journaling outside tick timer","ipc_bytes":bytes,"max_request_bytes":max_request,"max_reply_bytes":max_reply,"prototype_packets_within_historical_1mib":max_request<=1024*1024&&max_reply<=1024*1024,"ipc_wait_ns":waits,"frame_boundary":"canonical snapshot available; no GPU or window"}),
    )
}
pub fn controls() -> Result<(), String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let mut rows = vec![];
    for (name, request) in [
        ("sequence", json!({"op":"begin","seq":3})),
        (
            "foreign-instance",
            json!({"op":"step","seq":1,"id":99,"view":{},"input":{}}),
        ),
        ("crash", json!({"op":"probe_exit"})),
        ("deadline", json!({"op":"probe_hang"})),
    ] {
        let mut pipe = Pipe::spawn(&exe, "--worker")?;
        pipe.call(
            json!({"op":"init","ids":[0],"config":{"sources":"same"}}),
            &mut no_query,
        )?;
        pipe.call(json!({"op":"begin","seq":1}), &mut no_query)?;
        let t = Instant::now();
        let error = match pipe.call(request, &mut no_query) {
            Ok(v)
                if (name == "sequence" || name == "foreign-instance")
                    && v["protocol_error"] == name =>
            {
                name.to_owned()
            }
            Err(e) if name == "deadline" && e.contains("deadline") => e,
            Err(e) if name == "crash" && e.contains("Child exited before reply") => e,
            other => return Err(format!("Wrong negative-control outcome {name}: {other:?}")),
        };
        rows.push(json!({"control":name,"error":error,"elapsed_ns":t.elapsed().as_nanos(),"child":pipe.pid()}));
    }
    emit(&json!({"controls":rows}))
}
pub fn dispatch(s: &dyn Scenario) -> Result<(), String> {
    let a = std::env::args().collect::<Vec<_>>();
    let result = match a.get(1).map(String::as_str) {
        Some("--worker") => worker(s),
        Some("--native") => native(s),
        Some("--controls") => controls(),
        Some("--case") if a.len() == 6 => run(s, &a),
        _ => Err("Usage: rust-p2 --case CONFIG MODE TICKS clean|observed".into()),
    };
    result
}
