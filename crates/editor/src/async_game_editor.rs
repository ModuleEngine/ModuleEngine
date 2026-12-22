//! Opt-in asynchronous Game viewer in the real Editor shell; no Project session.
pub(crate) mod client;
mod transport;
use client::{Action, Client, Snapshot, View};
use eframe::egui;
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    fs::{File, OpenOptions},
    io::{Read, Write},
    path::Path,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

#[derive(Clone, Copy, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
enum Mode {
    Manual,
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
    timeout_ms: u64,
}

struct Journal {
    file: File,
    count: usize,
    bytes: usize,
}
impl Journal {
    fn new() -> Result<Self, String> {
        Ok(Self {
            file: OpenOptions::new()
                .write(true)
                .create_new(true)
                .open("events.jsonl")
                .map_err(|e| e.to_string())?,
            count: 0,
            bytes: 0,
        })
    }
    fn emit(&mut self, value: Value) -> Result<(), String> {
        let bytes = serde_json::to_vec(&value).map_err(|e| e.to_string())?;
        if self.count >= 4096 || self.bytes + bytes.len() > 32 * 1024 * 1024 {
            return Err("Event journal limit exceeded".into());
        }
        self.file
            .write_all(&bytes)
            .and_then(|_| self.file.write_all(b"\n"))
            .and_then(|_| self.file.flush())
            .map_err(|e| e.to_string())?;
        self.count += 1;
        self.bytes += bytes.len() + 1;
        Ok(())
    }
}

struct Painted {
    snapshot: Option<Snapshot>,
    rect: Option<[i64; 4]>,
    ppp: f32,
    generation: u64,
}
struct Viewer {
    config: Config,
    client: Client,
    view: View,
    journal: Journal,
    started: Instant,
    phase: &'static str,
    presented_since: Option<Instant>,
    generation: u64,
    intent: u64,
    pending: Option<u64>,
    desired_connected: bool,
    speed: u64,
    phase_tick: u64,
    first_tick: Option<u64>,
    phase_session: u64,
    disconnected_tick: u64,
    painted: Option<Painted>,
    capture_count: usize,
    capture_phase: Option<&'static str>,
    last_capture: Instant,
    adapter: String,
    present_mode: String,
    terminal: Arc<Mutex<Option<Result<(), String>>>>,
}
// The shell samples managed textures through an sRGB view with a linear sampler.
// Represent each opaque scanline as flat runs of the transmitted RGB values.
// Integer pixel boundaries avoid filtering. At 160x90 even a frame with no
// constant runs needs at most 14,400 quads, in one mesh on the Editor side.
fn image_mesh(rgba: &[u8], bounds: egui::Rect, ppp: f32) -> egui::Mesh {
    debug_assert_eq!(rgba.len(), transport::FRAME_BYTES);
    let point = |x: usize, y: usize| {
        egui::pos2(
            (bounds.left() + x as f32 * bounds.width() / 160.0) / ppp,
            (bounds.top() + y as f32 * bounds.height() / 90.0) / ppp,
        )
    };
    let mut mesh = egui::Mesh::default();
    for (y, row) in rgba.as_chunks::<{ 160 * 4 }>().0.iter().enumerate() {
        let mut x = 0;
        while x < 160 {
            let px = &row[4 * x..4 * x + 4];
            let mut end = x + 1;
            while end < 160 && &row[4 * end..4 * end + 4] == px {
                end += 1;
            }
            mesh.add_colored_rect(
                egui::Rect::from_min_max(point(x, y), point(end, y + 1)),
                egui::Color32::from_rgb(px[0], px[1], px[2]),
            );
            x = end;
        }
    }
    mesh
}

impl Viewer {
    fn new(
        config: Config,
        terminal: Arc<Mutex<Option<Result<(), String>>>>,
    ) -> Result<Self, String> {
        let client = Client::new(config.port, config.game_id.clone(), config.token.clone())?;
        let mut app = Self {
            config,
            client,
            view: View::default(),
            journal: Journal::new()?,
            started: Instant::now(),
            phase: "connecting",
            presented_since: None,
            generation: 0,
            intent: 0,
            pending: None,
            desired_connected: false,
            speed: 3,
            phase_tick: 0,
            first_tick: None,
            phase_session: 0,
            disconnected_tick: 0,
            painted: None,
            capture_count: 0,
            capture_phase: None,
            last_capture: Instant::now(),
            adapter: "headless".into(),
            present_mode: "none".into(),
            terminal,
        };
        app.log(json!({"event":"started","pid":std::process::id(),"game_id":app.config.game_id}))?;
        app.connection(true)?;
        Ok(app)
    }
    fn log(&mut self, mut value: Value) -> Result<(), String> {
        value["elapsed_ms"] = json!(self.started.elapsed().as_secs_f64() * 1000.0);
        value["phase"] = json!(self.phase);
        self.journal.emit(value)
    }
    fn phase(&mut self, name: &'static str) -> Result<(), String> {
        self.phase = name;
        self.presented_since = None;
        self.phase_tick = self.view.snapshot.as_ref().map_or(0, |s| s.tick);
        self.first_tick = None;
        self.log(json!({"event":"phase","name":name}))
    }
    fn connection(&mut self, connect: bool) -> Result<(), String> {
        let next = self
            .generation
            .checked_add(1)
            .ok_or("Generation exhausted")?;
        self.client.action(if connect {
            Action::Connect(next)
        } else {
            Action::Disconnect(next)
        })?;
        self.generation = next;
        self.desired_connected = connect;
        self.view.connected = false;
        self.view.snapshot = None;
        self.painted = None;
        self.log(json!({"event":"connect_action","connect":connect,"generation":next}))
    }
    fn command(&mut self, kind: &str, speed: Option<u64>) -> Result<(), String> {
        if self.pending.is_some() || !self.view.connected {
            return Err("Wait for connection/command result".into());
        }
        let intent = self
            .intent
            .checked_add(1)
            .filter(|n| *n <= 256)
            .ok_or("Command limit reached")?;
        self.client.action(Action::Command {
            intent,
            kind: kind.into(),
            speed,
        })?;
        self.intent = intent;
        self.pending = Some(intent);
        self.log(json!({"event":"command_action","intent":intent,"kind":kind,"speed":speed}))
    }
    fn fail(&mut self, error: String) {
        if self.terminal.lock().unwrap().is_some() {
            return;
        }
        self.phase = "failed";
        let _ = self.log(json!({"event":"failed","error":error}));
        *self.terminal.lock().unwrap() = Some(Err(error));
    }
    fn poll(&mut self) -> Result<(), String> {
        self.view = self.client.poll();
        let events = std::mem::take(&mut self.view.events);
        if self.view.generation != self.generation {
            self.view.connected = false;
            self.view.snapshot = None;
        } else {
            for event in events {
                self.log(event)?;
            }
        }
        if self
            .pending
            .is_some_and(|id| self.view.completed_intent >= id)
        {
            self.pending = None;
        }
        if self.started.elapsed() > Duration::from_millis(self.config.timeout_ms) {
            return Err("Prototype timeout before completion".into());
        }
        if self.config.mode != Mode::Manual {
            if let Some(error) = self.view.error.clone() {
                return Err(error);
            }
            self.automate()?;
        }
        Ok(())
    }
    fn held(&self, ms: u64) -> bool {
        self.presented_since
            .is_some_and(|at| at.elapsed() >= Duration::from_millis(ms))
    }
    fn automate(&mut self) -> Result<(), String> {
        let state = self.view.snapshot.clone();
        match self.phase {
            "connecting" if state.is_some() => self.phase("observing")?,
            "observing" => {
                if let Some(s) = state {
                    let start = *self.first_tick.get_or_insert(s.tick);
                    if self.held(2000) && s.tick > start + 1 {
                        self.command("pause", None)?;
                        self.phase("pause_pending")?;
                    }
                }
            }
            "pause_pending"
                if self.pending.is_none() && state.as_ref().is_some_and(|s| s.paused) =>
            {
                self.phase("paused")?
            }
            "paused" if self.held(2000) => {
                self.command("speed", Some(3))?;
                self.phase("speed_pending")?;
            }
            "speed_pending"
                if self.pending.is_none()
                    && state.as_ref().is_some_and(|s| s.paused && s.speed == 3) =>
            {
                self.phase("speed3_paused")?
            }
            "speed3_paused" if self.held(2000) => {
                self.command("resume", None)?;
                self.phase("resume_pending")?;
            }
            "resume_pending"
                if self.pending.is_none()
                    && state.as_ref().is_some_and(|s| !s.paused && s.speed == 3) =>
            {
                self.phase("resumed")?
            }
            "resumed"
                if self.held(2000)
                    && state.as_ref().is_some_and(|s| s.tick > self.phase_tick + 1) =>
            {
                self.phase_session = self.view.session;
                self.disconnected_tick = state.as_ref().unwrap().tick;
                self.connection(false)?;
                self.phase("disconnected")?;
            }
            "disconnected" if self.held(1200) => {
                self.connection(true)?;
                self.phase("reconnecting")?;
            }
            "reconnecting"
                if self.view.session > self.phase_session
                    && state.as_ref().is_some_and(|s| {
                        !s.paused && s.speed == 3 && s.tick > self.disconnected_tick
                    }) =>
            {
                self.phase("reconnected")?
            }
            "reconnected"
                if self.held(2000)
                    && state.as_ref().is_some_and(|s| s.tick > self.phase_tick + 1) =>
            {
                self.phase("complete")?;
                self.log(json!({"event":"completed","success":true}))?;
                *self.terminal.lock().unwrap() = Some(Ok(()));
            }
            _ => {}
        }
        Ok(())
    }
    fn presented(&mut self, headless: bool) -> Result<(), String> {
        self.presented_since.get_or_insert_with(Instant::now);
        let phase_changed = self.capture_phase != Some(self.phase);
        let live = matches!(self.phase, "observing" | "resumed" | "reconnected");
        if !(phase_changed || live && self.last_capture.elapsed() >= Duration::from_millis(500)) {
            return Ok(());
        }
        if self.capture_count >= 64 {
            return Err("Frame evidence limit exceeded".into());
        }
        self.capture_count += 1;
        self.capture_phase = Some(self.phase);
        self.last_capture = Instant::now();
        let painted = self.painted.as_ref();
        let state = painted.and_then(|p| p.snapshot.as_ref());
        let file = if let Some(s) = state.filter(|s| !s.rgba.is_empty()) {
            let name = format!("frame-{:04}.rgba", self.capture_count);
            let mut file = OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&name)
                .map_err(|e| e.to_string())?;
            file.write_all(&s.rgba).map_err(|e| e.to_string())?;
            Some(name)
        } else {
            None
        };
        let value = json!({"event":if headless{"headless_snapshot"}else{"presented"},
            "session":self.view.session,"generation":painted.map(|p|p.generation),
            "tick":state.map(|s|s.tick),"revision":state.map(|s|s.revision),"frame_serial":state.map(|s|s.serial),
            "paused":state.map(|s|s.paused),"speed":state.map(|s|s.speed),"world":state.map(|s|&s.world),
            "rgba_file":file,"rgba_size":[160,90],"image_rect_client_px":painted.and_then(|p|p.rect),
            "pixels_per_point":painted.map(|p|p.ppp),"adapter":self.adapter,"present_mode":self.present_mode});
        self.log(value)
    }
    fn draw(&mut self, ui: &mut egui::Ui) {
        if let Err(error) = self.poll() {
            self.fail(error);
        }
        ui.heading("Autonomous Game · Editor connection");
        ui.label(format!(
            "{} · session {} · {}",
            self.phase,
            self.view.session,
            if self.view.connected {
                "Connected"
            } else {
                "Disconnected"
            }
        ));
        if let Some(error) = &self.view.error {
            ui.colored_label(ui.visuals().error_fg_color, error);
        }
        let ready = self.view.connected && self.pending.is_none();
        ui.horizontal_wrapped(|ui| {
            if ui
                .add_enabled(ready, egui::Button::new("Pause"))
                .on_hover_text("Pause Game; Editor stays responsive")
                .clicked()
                && let Err(e) = self.command("pause", None)
            {
                self.view.error = Some(e);
            }
            if ui.add_enabled(ready, egui::Button::new("Resume")).clicked()
                && let Err(e) = self.command("resume", None)
            {
                self.view.error = Some(e);
            }
            ui.add(egui::DragValue::new(&mut self.speed).range(1..=4));
            if ui
                .add_enabled(ready, egui::Button::new("Apply speed"))
                .clicked()
                && let Err(e) = self.command("speed", Some(self.speed))
            {
                self.view.error = Some(e);
            }
            if ui
                .add_enabled(self.desired_connected, egui::Button::new("Disconnect"))
                .clicked()
                && let Err(e) = self.connection(false)
            {
                self.view.error = Some(e);
            }
            if ui
                .add_enabled(!self.view.connected, egui::Button::new("Reconnect"))
                .clicked()
                && let Err(e) = self.connection(true)
            {
                self.view.error = Some(e);
            }
        });
        let ppp = ui.ctx().pixels_per_point();
        let mut rect = None;
        if let Some(snapshot) = self.view.snapshot.clone().filter(|s| !s.rgba.is_empty()) {
            let scale = ((ui.available_width() * ppp) / 160.0)
                .floor()
                .min(((ui.available_height() - 60.0).max(90.0 / ppp) * ppp / 90.0).floor())
                .clamp(1.0, 4.0);
            let (viewport, _) = ui.allocate_exact_size(
                egui::vec2(160.0 * scale / ppp, 90.0 * scale / ppp),
                egui::Sense::hover(),
            );
            let origin = egui::pos2(
                (viewport.min.x * ppp).round(),
                (viewport.min.y * ppp).round(),
            );
            let bounds = egui::Rect::from_min_size(origin, egui::vec2(160.0 * scale, 90.0 * scale));
            ui.painter()
                .add(egui::Shape::mesh(image_mesh(&snapshot.rgba, bounds, ppp)));
            rect = Some([
                bounds.min.x as i64,
                bounds.min.y as i64,
                bounds.max.x as i64,
                bounds.max.y as i64,
            ]);
            ui.label(format!(
                "tick {} · revision {} · paused {} · speed {}",
                snapshot.tick, snapshot.revision, snapshot.paused, snapshot.speed
            ));
            egui::CollapsingHeader::new("Game state").show(ui, |ui| {
                egui::ScrollArea::vertical()
                    .max_height(120.0)
                    .show(ui, |ui| {
                        ui.monospace(
                            serde_json::to_string_pretty(&snapshot.world).unwrap_or_default(),
                        );
                    });
            });
        } else {
            ui.label("No current Game image. Previous image discarded.");
        }
        self.painted = Some(Painted {
            snapshot: self.view.snapshot.clone().filter(|s| !s.rgba.is_empty()),
            rect,
            ppp,
            generation: self.generation,
        });
        ui.ctx().request_repaint_after(Duration::from_millis(16));
        if self.terminal.lock().unwrap().is_some() {
            ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close);
        }
    }
}
impl module_engine_native_ui::NativeApp for Viewer {
    fn ui(&mut self, ui: &mut egui::Ui, _window: &module_engine_native_ui::Window) {
        self.draw(ui);
    }
    fn frame_presented(&mut self, frame: module_engine_native_ui::WindowPresentation) {
        self.present_mode = frame.present_mode.into();
        if let Err(error) = self.presented(false) {
            self.fail(error);
        }
    }
    fn on_exit(&mut self) {
        let _ = self.log(json!({"event":"stopped","complete":self.phase=="complete"}));
    }
}

pub(crate) fn run(path: &Path) -> Result<(), String> {
    if !path.is_absolute() {
        return Err("Prototype config must be absolute".into());
    }
    let cwd = std::env::current_dir()
        .map_err(|e| e.to_string())?
        .canonicalize()
        .map_err(|e| e.to_string())?;
    if path
        .parent()
        .ok_or("Missing config parent")?
        .canonicalize()
        .map_err(|e| e.to_string())?
        != cwd
    {
        return Err("Config must live in isolated per-app current directory".into());
    }
    let mut bytes = Vec::new();
    File::open(path)
        .map_err(|e| e.to_string())?
        .take(16385)
        .read_to_end(&mut bytes)
        .map_err(|e| e.to_string())?;
    if bytes.len() > 16384 {
        return Err("Config limit exceeded".into());
    }
    let config: Config = serde_json::from_slice(&bytes).map_err(|e| e.to_string())?;
    if config.port == 0
        || !(1000..=120000).contains(&config.timeout_ms)
        || config.game_id.len() != 32
        || !config.game_id.bytes().all(|b| b.is_ascii_hexdigit())
        || config.token.len() != 64
        || !config.token.bytes().all(|b| b.is_ascii_hexdigit())
    {
        return Err("Invalid prototype config".into());
    }
    let mode = config.mode;
    let terminal = Arc::new(Mutex::new(None));
    if mode == Mode::Headless {
        let mut viewer = Viewer::new(config, terminal.clone())?;
        while terminal.lock().unwrap().is_none() {
            if let Err(error) = viewer.poll() {
                viewer.fail(error);
                break;
            }
            viewer.painted = Some(Painted {
                snapshot: viewer.view.snapshot.clone(),
                rect: None,
                ppp: 1.0,
                generation: viewer.generation,
            });
            if let Err(error) = viewer.presented(true) {
                viewer.fail(error);
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        let _ = viewer.log(json!({"event":"stopped","complete":viewer.phase=="complete"}));
    } else {
        let result = terminal.clone();
        module_engine_native_ui::run(
            crate::project::source_root(),
            egui::ViewportBuilder::default()
                .with_title("ModuleEngine · Async Game Editor prototype")
                .with_inner_size([760.0, 600.0])
                .with_min_inner_size([360.0, 400.0])
                .with_active(false),
            move |ctx, _window, bridge| {
                crate::app::configure_style(ctx);
                let mut viewer = Viewer::new(config, result)?;
                viewer.adapter = bridge.adapter.clone();
                viewer.present_mode = bridge.present_mode.into();
                viewer.log(json!({"event":"graphics","adapter":viewer.adapter,"present_mode":viewer.present_mode}))?;
                Ok(Box::new(viewer))
            },
        )?;
    }
    let result = terminal.lock().unwrap().take();
    match result {
        Some(result) => result,
        None if mode == Mode::Manual => Ok(()),
        None => Err("Editor closed before automation completed".into()),
    }
}

#[cfg(test)]
mod image_tests {
    use super::*;
    #[test]
    fn scanlines_preserve_exact_opaque_edges_at_fractional_dpi() {
        let mut rgba = [42, 48, 58, 255].repeat(160 * 90);
        rgba[4..8].copy_from_slice(&[14, 24, 32, 255]);
        let bounds = egui::Rect::from_min_size(egui::pos2(5., 10.), egui::vec2(640., 360.));
        let mesh = image_mesh(&rgba, bounds, 1.25);
        assert_eq!(mesh.vertices.len(), (90 + 2) * 4);
        let patch = &mesh.vertices[4..8];
        assert!(
            patch
                .iter()
                .all(|v| v.color == egui::Color32::from_rgb(14, 24, 32))
        );
        let physical = patch
            .iter()
            .map(|v| {
                (
                    (v.pos.x * 1.25).round() as i32,
                    (v.pos.y * 1.25).round() as i32,
                )
            })
            .collect::<Vec<_>>();
        for corner in [(9, 10), (9, 14), (13, 10), (13, 14)] {
            assert!(physical.contains(&corner));
        }
    }
}
