//! Verification-only real Editor viewer for the standalone native scene prototype.
mod transport;
#[path = "../../native-ui/src/native_scene_viewer.rs"]
mod viewer;

use serde::Deserialize;
use serde_json::json;
use std::{
    path::{Path, PathBuf},
    sync::{Arc, atomic::Ordering},
    time::{Duration, Instant},
};

#[derive(Clone, Copy, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
enum Mode {
    Automated,
    Headless,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Config {
    mode: Mode,
    game_id: String,
    token: String,
    port: u16,
    commands: bool,
    timeout_ms: u64,
    backend_root: PathBuf,
}

pub fn run(path: &Path) -> Result<(), String> {
    if !path.is_absolute() {
        return Err("Native scene config must be absolute".into());
    }
    let bytes = std::fs::read(path).map_err(|e| e.to_string())?;
    if bytes.len() > 16384 {
        return Err("Native scene config capacity exceeded".into());
    }
    let config: Config = serde_json::from_slice(&bytes).map_err(|e| e.to_string())?;
    if config.port == 0
        || !(1000..=120000).contains(&config.timeout_ms)
        || config.game_id.len() != 32
        || !config.game_id.bytes().all(|b| b.is_ascii_hexdigit())
        || config.token.len() != 64
        || !config.token.bytes().all(|b| b.is_ascii_hexdigit())
        || !config.backend_root.is_absolute()
        || !config.backend_root.is_dir()
        || (config.mode == Mode::Headless && config.commands)
    {
        return Err("Invalid native scene config".into());
    }
    let shared = Arc::new(viewer::SharedView::default());
    let connection = transport::Connection::start(&config, shared.clone())?;
    let result = if config.mode == Mode::Headless {
        headless(&shared, config.timeout_ms)
    } else {
        viewer::run(
            config.backend_root.clone(),
            shared.clone(),
            connection.commands.clone(),
            viewer::ViewOptions {
                title: "ModuleEngine · Native scene Editor".into(),
                commands: config.commands,
                timeout_ms: config.timeout_ms,
            },
        )
    };
    let cleanup = connection.finish();
    result.and(cleanup)
}

fn headless(shared: &viewer::SharedView, timeout_ms: u64) -> Result<(), String> {
    let started = Instant::now();
    let mut journal = viewer::Journal::new()?;
    let mut last = None;
    let mut last_tick = None;
    let mut last_complete = false;
    journal.emit(json!({"event":"started","mode":"headless","pid":std::process::id()}))?;
    loop {
        if let Some(error) = shared
            .failure
            .lock()
            .map_err(|_| "Scene failure lock poisoned")?
            .clone()
        {
            return Err(error);
        }
        if started.elapsed() > Duration::from_millis(timeout_ms) {
            return Err("Headless scene deadline exceeded".into());
        }
        let latest = shared
            .latest
            .lock()
            .map_err(|_| "Scene latest lock poisoned")?
            .clone();
        if let Some(frame) = latest {
            let seq = frame.header["frame_seq"]
                .as_u64()
                .ok_or("Missing frame_seq")?;
            if last != Some(seq) {
                journal.emit(json!({"event":"received","tick":frame.header["tick"],"frame_seq":seq,
                    "received_qpc":frame.header["received_qpc"],"render_done_qpc":frame.header["render_done_qpc"]}))?;
                last = Some(seq);
                last_tick = frame.header["tick"].as_u64();
                last_complete = frame.header["completed"] == true;
            }
        }
        if shared.completed.load(Ordering::Acquire) && last_complete {
            return journal.emit(
                json!({"event":"stopped","complete":true,"tick":last_tick,"last_frame_seq":last}),
            );
        }
        std::thread::sleep(Duration::from_millis(2));
    }
}
