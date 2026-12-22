//! Verification-only headless driver of the exact existing Editor Client.
//! No authored project session and no new production protocol.
use crate::async_game_editor::client::{Action, Client};
use serde_json::{Value, json};
use std::{
    fs::OpenOptions,
    io::Write,
    path::Path,
    time::{Duration, Instant},
};

fn record(file: &mut std::fs::File, value: Value) -> Result<(), String> {
    serde_json::to_writer(&mut *file, &value).map_err(|e| e.to_string())?;
    file.write_all(b"\n")
        .and_then(|_| file.flush())
        .map_err(|e| e.to_string())
}
pub(crate) fn run(path: &Path) -> Result<(), String> {
    if !path.is_absolute() {
        return Err("absolute isolated config required".into());
    }
    let config: Value = serde_json::from_slice(&std::fs::read(path).map_err(|e| e.to_string())?)
        .map_err(|e| e.to_string())?;
    let port = config["port"]
        .as_u64()
        .filter(|v| *v > 0 && *v <= 65535)
        .ok_or("port")? as u16;
    let game = config["game_id"]
        .as_str()
        .filter(|s| s.len() == 32 && s.bytes().all(|b| b.is_ascii_hexdigit()))
        .ok_or("game_id")?;
    let token = config["token"]
        .as_str()
        .filter(|s| s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit()))
        .ok_or("token")?;
    let timeout = config["timeout_ms"]
        .as_u64()
        .filter(|v| (100..=300000).contains(v))
        .ok_or("timeout")?;
    let client = Client::new(port, game.into(), token.into())?;
    let mut log = OpenOptions::new()
        .create_new(true)
        .write(true)
        .open("recovery-events.jsonl")
        .map_err(|e| e.to_string())?;
    let start = Instant::now();
    let mut control = 0;
    let mut serial = 0;
    let mut generation = 1;
    let mut heartbeat = Instant::now();
    client.action(Action::Connect(generation))?;
    record(
        &mut log,
        json!({"event":"editor_started","pid":std::process::id(),"headless":true}),
    )?;
    loop {
        if start.elapsed() > Duration::from_millis(timeout) {
            return Err("recovery Editor wall cap".into());
        }
        if let Ok(bytes) = std::fs::read("recovery-control.json") {
            if bytes.len() > 1024 {
                return Err("control bound".into());
            }
            let request: Value = serde_json::from_slice(&bytes).map_err(|e| e.to_string())?;
            let seq = request["seq"].as_u64().ok_or("control seq")?;
            if seq > control {
                if seq != control + 1 || seq > 64 {
                    return Err("control gap/bound".into());
                }
                match request["op"].as_str() {
                    Some("connect") => {
                        generation += 1;
                        client.action(Action::Connect(generation))?;
                    }
                    Some("disconnect") => {
                        generation += 1;
                        client.action(Action::Disconnect(generation))?;
                    }
                    Some("command") => {
                        let kind = request["kind"]
                            .as_str()
                            .filter(|v| ["pause", "resume", "speed"].contains(v))
                            .ok_or("control kind")?;
                        let speed = if kind == "speed" {
                            Some(
                                request["speed"]
                                    .as_u64()
                                    .filter(|v| (1..=4).contains(v))
                                    .ok_or("control speed")?,
                            )
                        } else {
                            None
                        };
                        client.action(Action::Command {
                            intent: seq,
                            kind: kind.into(),
                            speed,
                        })?;
                    }
                    Some("finish") => {
                        record(
                            &mut log,
                            json!({"event":"editor_finished","control_seq":seq,"elapsed_ns":start.elapsed().as_nanos(),"pid":std::process::id()}),
                        )?;
                        return Ok(());
                    }
                    _ => return Err("unsupported verification control".into()),
                }
                control = seq;
                record(
                    &mut log,
                    json!({"event":"control","seq":seq,"op":request["op"],"elapsed_ns":start.elapsed().as_nanos()}),
                )?;
            }
        }
        let view = client.poll();
        for event in view.events {
            record(
                &mut log,
                json!({"event":"client","elapsed_ns":start.elapsed().as_nanos(),"data":event}),
            )?;
        }
        if let Some(snapshot) = view.snapshot {
            if snapshot.serial != serial {
                serial = snapshot.serial;
                record(
                    &mut log,
                    json!({"event":"snapshot","elapsed_ns":start.elapsed().as_nanos(),"session":view.session,"tick":snapshot.tick,"revision":snapshot.revision,"paused":snapshot.paused,"speed":snapshot.speed,"world":snapshot.world}),
                )?;
                if snapshot.paused || serial % 60 == 0 {
                    let name = format!("frame-{}-{}.rgba", view.session, serial);
                    let mut f = OpenOptions::new()
                        .create_new(true)
                        .write(true)
                        .open(&name)
                        .map_err(|e| e.to_string())?;
                    f.write_all(&snapshot.rgba).map_err(|e| e.to_string())?;
                    record(
                        &mut log,
                        json!({"event":"frame","file":name,"tick":snapshot.tick,"revision":snapshot.revision,"session":view.session}),
                    )?;
                }
            }
        }
        if heartbeat.elapsed() >= Duration::from_millis(100) {
            record(
                &mut log,
                json!({"event":"heartbeat","elapsed_ns":start.elapsed().as_nanos(),"pid":std::process::id(),"connected":view.connected,"error":view.error,"control_seq":control}),
            )?;
            heartbeat = Instant::now();
        }
        std::thread::sleep(Duration::from_millis(5));
    }
}
