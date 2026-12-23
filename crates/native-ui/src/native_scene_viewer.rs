//! One actual native window shared by the standalone Game and verification Editor.
use module_engine_native_ui::{
    FrameBridge, NativeApp, OpaqueTexture, Window, WindowOptions, WindowPresentation, egui,
};
use serde_json::{Value, json};
use std::{
    fs::{File, OpenOptions},
    io::Write,
    path::PathBuf,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
        mpsc::SyncSender,
    },
    time::{Duration, Instant},
};

pub const WIDTH: usize = 1920;
pub const HEIGHT: usize = 1080;
pub const FRAME_BYTES: usize = WIDTH * HEIGHT * 4;
const TOP: usize = 40;

pub struct SceneFrame {
    pub header: Value,
    pub rgba: Arc<Vec<u8>>,
}

#[derive(Default)]
pub struct SharedView {
    pub latest: Mutex<Option<Arc<SceneFrame>>>,
    pub completed: AtomicBool,
    pub failure: Mutex<Option<String>>,
    wake: Mutex<Option<egui::Context>>,
}

impl SharedView {
    pub fn publish(&self, frame: Arc<SceneFrame>) -> Result<(), String> {
        *self
            .latest
            .lock()
            .map_err(|_| "Scene latest lock poisoned")? = Some(frame);
        if let Some(ctx) = self
            .wake
            .lock()
            .map_err(|_| "Scene wake lock poisoned")?
            .as_ref()
        {
            ctx.request_repaint();
        }
        Ok(())
    }
}

pub struct ViewOptions {
    pub title: String,
    pub commands: bool,
    pub timeout_ms: u64,
}

#[cfg(windows)]
pub fn qpc() -> Result<u64, String> {
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn QueryPerformanceCounter(value: *mut i64) -> i32;
    }
    let mut value = 0i64;
    // SAFETY: Windows writes the counter to this live stack value.
    if unsafe { QueryPerformanceCounter(&mut value) } == 0 || value < 0 {
        return Err("QueryPerformanceCounter failed".into());
    }
    Ok(value as u64)
}

#[cfg(not(windows))]
pub fn qpc() -> Result<u64, String> {
    Err("Native scene QPC verification requires Windows".into())
}

pub struct Journal {
    file: File,
    rows: usize,
    bytes: usize,
}

impl Journal {
    pub fn new() -> Result<Self, String> {
        Ok(Self {
            file: OpenOptions::new()
                .write(true)
                .create_new(true)
                .open("events.jsonl")
                .map_err(|e| e.to_string())?,
            rows: 0,
            bytes: 0,
        })
    }

    pub fn emit(&mut self, value: Value) -> Result<(), String> {
        let bytes = serde_json::to_vec(&value).map_err(|e| e.to_string())?;
        if self.rows >= 8192 || self.bytes + bytes.len() + 1 > 32 * 1024 * 1024 {
            return Err("Native scene journal capacity exceeded".into());
        }
        self.file
            .write_all(&bytes)
            .and_then(|_| self.file.write_all(b"\n"))
            .and_then(|_| self.file.flush())
            .map_err(|e| e.to_string())?;
        self.rows += 1;
        self.bytes += bytes.len() + 1;
        Ok(())
    }
}

#[derive(Clone)]
struct Capture {
    seq: u64,
    source: String,
}

struct Viewer {
    observing: bool,
    requested: bool,
    shared: Arc<SharedView>,
    commands: SyncSender<Value>,
    options: ViewOptions,
    texture: OpaqueTexture,
    current: Option<Arc<SceneFrame>>,
    painted: Option<Arc<SceneFrame>>,
    presented_seq: u64,
    last_applied: u64,
    next_command: u64,
    automation: u8,
    journal: Journal,
    started: Instant,
    closing: bool,
    resized: bool,
    terminal: Arc<Mutex<Option<Result<(), String>>>>,
    pending_copy_ns: u128,
}

impl Viewer {
    fn fail(&mut self, error: String) {
        let _ = self.journal.emit(json!({"event":"failed","error":error}));
        *self.terminal.lock().unwrap_or_else(|e| e.into_inner()) = Some(Err(error));
        self.closing = true;
    }

    fn command(&mut self, kind: &str, action: Option<&str>) -> Result<(), String> {
        if !self.options.commands {
            return Err("Commands disabled in this control run".into());
        }
        let seq = self.next_command;
        let mut command = json!({"op":"command","seq":seq,"kind":kind});
        if let Some(action) = action {
            command["action"] = json!(action);
        }
        let sent_qpc = qpc()?;
        // No blocking send on the UI thread. A full FIFO is an explicit failure.
        self.commands
            .try_send(command)
            .map_err(|e| format!("Native command FIFO: {e}"))?;
        self.next_command = seq.checked_add(1).ok_or("Command sequence exhausted")?;
        self.journal
            .emit(json!({"event":"sent","seq":seq,"kind":kind,"action":action,"sent_qpc":sent_qpc}))
    }

    // Only the two held, hashed window controls request this extra copy.
    // The tag follows the actual GPU paint, independently of the OS sample.
    fn observe(&mut self, ctx: &egui::Context) -> Result<(), String> {
        let pixels = ctx.input(|i| {
            i.events.iter().find_map(|event| match event {
                egui::Event::Screenshot {
                    viewport_id,
                    user_data,
                    image,
                } if *viewport_id == egui::ViewportId::ROOT => {
                    let tag = user_data.data.as_ref()?.downcast_ref::<Capture>()?;
                    Some((tag.clone(), image.clone()))
                }
                _ => None,
            })
        });
        if let Some((tag, image)) = pixels {
            let bytes: Vec<_> = image.pixels.iter().flat_map(|p| p.to_array()).collect();
            File::create_new("swapchain.rgba")
                .and_then(|mut f| f.write_all(&bytes))
                .map_err(|e| e.to_string())?;
            let info = json!({"extent": image.size, "frame_seq":tag.seq, "sha256":tag.source});
            File::create_new("swapchain.json")
                .and_then(|mut f| f.write_all(info.to_string().as_bytes()))
                .map_err(|e| e.to_string())?;
            self.observing = false;
        }
        Ok(())
    }

    fn prepare(&mut self) -> Result<(), String> {
        if let Some(error) = self
            .shared
            .failure
            .lock()
            .map_err(|_| "Scene failure lock poisoned")?
            .clone()
        {
            return Err(error);
        }
        if self.started.elapsed() > Duration::from_millis(self.options.timeout_ms) {
            return Err("Native scene viewer deadline exceeded".into());
        }
        let latest = self
            .shared
            .latest
            .lock()
            .map_err(|_| "Scene latest lock poisoned")?
            .clone();
        if let Some(frame) = latest {
            let seq = frame.header["frame_seq"]
                .as_u64()
                .ok_or("Missing frame_seq")?;
            if self
                .current
                .as_ref()
                .is_none_or(|old| seq > old.header["frame_seq"].as_u64().unwrap_or(0))
            {
                if frame.rgba.len() != FRAME_BYTES {
                    return Err("Native scene has incorrect frame bytes".into());
                }
                let started = Instant::now();
                self.texture.update(frame.rgba.as_slice())?;
                // This is CPU staging preparation; native paint includes the
                // actual GPU upload/wait. The two costs are never conflated.
                self.pending_copy_ns = started.elapsed().as_nanos();
                self.current = Some(frame);
            }
        }
        if self.options.commands {
            let tick = self
                .current
                .as_ref()
                .and_then(|f| f.header["tick"].as_u64())
                .unwrap_or(0);
            if self.automation == 0 && tick >= 60 {
                self.command("input", Some("g1.restart"))?;
                self.automation = 1;
            } else if self.automation == 1 && self.last_applied >= 1 && tick >= 90 {
                self.command("input", Some("g1.east"))?;
                self.automation = 2;
            }
        }
        let complete = self.shared.completed.load(Ordering::Acquire);
        let final_seq = if complete {
            self.shared
                .latest
                .lock()
                .map_err(|_| "Scene latest lock poisoned")?
                .as_ref()
                .filter(|f| f.header["completed"] == true)
                .and_then(|f| f.header["frame_seq"].as_u64())
        } else {
            None
        };
        let last = self
            .current
            .as_ref()
            .filter(|f| f.header["completed"] == true)
            .and_then(|f| f.header["frame_seq"].as_u64());
        if complete && last.is_some_and(|seq| Some(seq) == final_seq && self.presented_seq >= seq) {
            if self.options.commands && (self.automation != 2 || self.last_applied < 2) {
                return Err("Game ended without showing both applied commands".into());
            }
            self.journal.emit(json!({"event":"stopped","complete":true,
                "tick":self.current.as_ref().map(|f| &f.header["tick"]),"last_frame_seq":last}))?;
            *self
                .terminal
                .lock()
                .map_err(|_| "Scene terminal lock poisoned")? = Some(Ok(()));
            self.closing = true;
        }
        Ok(())
    }
}

impl NativeApp for Viewer {
    fn ui(&mut self, ui: &mut egui::Ui, window: &Window) {
        if self.closing {
            ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close);
            return;
        }
        let ppp = ui.ctx().pixels_per_point();
        if !self.resized {
            ui.ctx()
                .send_viewport_cmd(egui::ViewportCommand::InnerSize(egui::vec2(
                    WIDTH as f32 / ppp,
                    (HEIGHT + TOP) as f32 / ppp,
                )));
            self.resized = true;
        }
        if self.observing
            && self.requested
            && let Err(error) = self.observe(ui.ctx())
        {
            self.fail(error);
        }
        if let Err(error) = self.prepare() {
            self.fail(error);
        }
        egui::Area::new(egui::Id::new("native-scene-controls"))
            .fixed_pos(egui::Pos2::ZERO)
            .show(ui.ctx(), |ui| {
                ui.horizontal(|ui| {
                    ui.label("Native Game · 1920×1080 · 1:1");
                    if self.options.commands {
                        for (label, kind, action) in [
                            ("Pause", "pause", None),
                            ("Resume", "resume", None),
                            ("Restart", "input", Some("g1.restart")),
                            ("East", "input", Some("g1.east")),
                        ] {
                            if ui.button(label).clicked()
                                && let Err(error) = self.command(kind, action)
                            {
                                self.fail(error);
                            }
                        }
                    } else {
                        ui.label("Commands disabled (comparison control)");
                    }
                });
            });
        let physical = window.inner_size();
        if physical.width >= WIDTH as u32 && physical.height >= (HEIGHT + TOP) as u32 {
            if let Some(frame) = &self.current {
                let bounds = egui::Rect::from_min_size(
                    egui::pos2(0., TOP as f32 / ppp),
                    egui::vec2(WIDTH as f32 / ppp, HEIGHT as f32 / ppp),
                );
                ui.painter().image(
                    self.texture.id,
                    bounds,
                    egui::Rect::from_min_max(egui::Pos2::ZERO, egui::pos2(1., 1.)),
                    egui::Color32::WHITE,
                );
                if self.observing
                    && !self.requested
                    && frame.header["tick"] == 240
                    && let (Some(seq), Some(hash)) = (
                        frame.header["frame_seq"].as_u64(),
                        frame.header["rgba_sha256"].as_str(),
                    )
                {
                    self.requested = true;
                    ui.ctx()
                        .send_viewport_cmd(egui::ViewportCommand::Screenshot(egui::UserData::new(
                            Capture {
                                seq,
                                source: hash.to_owned(),
                            },
                        )));
                }
                self.painted = Some(frame.clone());
            }
        } else {
            self.painted = None;
        }
        // New frames wake the window through SharedView::publish; the slow
        // watchdog only checks deadlines/completion when the producer is idle.
        ui.ctx().request_repaint_after(Duration::from_millis(100));
    }

    fn frame_presented(&mut self, presentation: WindowPresentation) {
        let Some(frame) = self.painted.take() else {
            return;
        };
        let Some(seq) = frame.header["frame_seq"].as_u64() else {
            self.fail("Missing presented frame sequence".into());
            return;
        };
        if seq <= self.presented_seq {
            return;
        }
        let result = (|| {
            let presented_qpc = qpc()?;
            if presentation.present_mode != "Immediate" {
                return Err("Native scene requires actual Immediate presentation".into());
            }
            self.journal
                .emit(json!({"event":"uploaded","tick":frame.header["tick"],
                "frame_seq":seq,"upload_ns":self.texture.last_upload_ns(),
                "pending_copy_ns":self.pending_copy_ns,"scope":"synchronous_native_gpu_upload"}))?;
            self.journal.emit(json!({"event":"presented","tick":frame.header["tick"],
                "frame_seq":seq,"last_applied":frame.header["last_applied"],
                "revision":frame.header["revision"],"render_done_qpc":frame.header["render_done_qpc"],
                "presented_qpc":presented_qpc,"present_mode":presentation.present_mode,
                "image_rect_client_px":[0,TOP,WIDTH,TOP+HEIGHT],"native_paint_ns":presentation.paint_elapsed.as_nanos(),
                "evidence":"native_present_submission_callback"}))?;
            self.presented_seq = seq;
            self.last_applied = frame.header["last_applied"]
                .as_u64()
                .ok_or("Missing last_applied")?;
            Ok(())
        })();
        if let Err(error) = result {
            self.fail(error);
        }
    }
}

pub fn run(
    root: PathBuf,
    shared: Arc<SharedView>,
    commands: SyncSender<Value>,
    options: ViewOptions,
) -> Result<(), String> {
    let terminal = Arc::new(Mutex::new(None));
    let status = terminal.clone();
    module_engine_native_ui::run_with_options(
        root,
        egui::ViewportBuilder::default()
            .with_title(options.title.clone())
            // Avoid a cascaded test window with its lower rows off-screen.
            .with_position([32., 32.])
            .with_inner_size([WIDTH as f32, (HEIGHT + TOP) as f32])
            .with_resizable(false)
            .with_active(false),
        WindowOptions {
            require_immediate: true,
            ..Default::default()
        },
        move |ctx, _, bridge: FrameBridge| {
            *shared.wake.lock().map_err(|_| "Scene wake lock poisoned")? = Some(ctx.clone());
            let texture = bridge.create_opaque_rgba(WIDTH, HEIGHT)?;
            let mut journal = Journal::new()?;
            journal.emit(json!({"event":"graphics","adapter":bridge.adapter,"present_mode":bridge.present_mode,
                "width":WIDTH,"height":HEIGHT,"commands":options.commands}))?;
            Ok(Box::new(Viewer {
                observing: std::env::var("MODULE_ENGINE_NATIVE_SCENE_CAPTURE").as_deref()
                    == Ok("1"),
                requested: false,
                shared,
                commands,
                options,
                texture,
                current: None,
                painted: None,
                presented_seq: 0,
                last_applied: 0,
                next_command: 1,
                automation: 0,
                journal,
                started: Instant::now(),
                closing: false,
                resized: false,
                terminal: status,
                pending_copy_ns: 0,
            }))
        },
    )?;
    terminal
        .lock()
        .map_err(|_| "Scene terminal lock poisoned")?
        .take()
        .unwrap_or_else(|| {
            Err("Native scene window closed before final frame was presented".into())
        })
}
