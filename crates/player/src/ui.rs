//! Standalone game presentation. Shares gameplay and renderer with editor Play.
use crate::gpu_presentation::{GpuPresentationBridge, GpuTexture};
pub use crate::presentations::{
    InputCollection, collect_input_for, collect_input_with_status_for, draw_hud_for,
    preview_aim_for, read_input_for,
};
use crate::presentations::{UiContribution, WindowUi};
use eframe::egui::{self, Color32, Pos2, Rect, Sense, Vec2};
use module_engine_core::GameInput;
use module_engine_host::GameHost;
use module_engine_host::game_worker::{FramePresentation, GameSnapshot, GameWorker, WorkerCommand};
use serde::Serialize;
use std::{
    collections::{BTreeSet, VecDeque},
    path::{Path, PathBuf},
    sync::{Arc, Mutex, Weak},
    time::{Duration, Instant},
};

const BENCHMARK_WARMUP: usize = 30;
const BENCHMARK_FRAMES: usize = 120;
const FRAME_BUDGET_MS: f64 = 1000. / 60.;

#[cfg(test)]
#[path = "benchmark_reference.rs"]
mod benchmark_reference;
#[path = "benchmark_replay.rs"]
mod benchmark_replay;
#[path = "ui/gpu_path_evidence.rs"]
mod gpu_path_evidence;
#[path = "stand_control.rs"]
mod stand_control;

#[path = "image_trace.rs"]
mod image_trace;
#[path = "present_mode.rs"]
mod present_mode;
pub use present_mode::{
    benchmark_present_mode, observe_benchmark_present_mode, record_window_mode,
};

fn physical_game_size(rect: Rect, scale: f32, minimized: bool) -> [u32; 2] {
    if minimized || !rect.is_positive() || !scale.is_finite() || scale <= 0. {
        return [0, 0];
    }
    [
        (rect.width() * scale).round() as u32,
        (rect.height() * scale).round() as u32,
    ]
}

#[cfg(test)]
mod physical_size_tests {
    use super::*;
    #[test]
    fn ordinary_canvas_tracks_resize_dpi_and_minimization() {
        let rect = |w, h| Rect::from_min_size(Pos2::ZERO, Vec2::new(w, h));
        assert_eq!(
            physical_game_size(rect(1280., 720.), 1., false),
            [1280, 720]
        );
        assert_eq!(
            physical_game_size(rect(1280., 720.), 1.5, false),
            [1920, 1080]
        );
        assert_eq!(
            physical_game_size(rect(900., 720.), 2., false),
            [1800, 1440]
        );
        assert_eq!(physical_game_size(rect(1280., 720.), 1., true), [0, 0]);
        assert_eq!(physical_game_size(rect(0., 720.), 1., false), [0, 0]);
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum BenchmarkArmMode {
    Automatic,
    Manual,
}
impl BenchmarkArmMode {
    fn name(self) -> &'static str {
        match self {
            Self::Automatic => "automatic",
            Self::Manual => "manual",
        }
    }
}
fn benchmark_arm_mode(value: Option<&str>) -> Result<BenchmarkArmMode, String> {
    match value {
        None | Some("automatic") => Ok(BenchmarkArmMode::Automatic),
        Some("manual") => Ok(BenchmarkArmMode::Manual),
        Some(_) => Err("MODULE_ENGINE_BENCHMARK_ARM must be automatic or manual".into()),
    }
}

fn benchmark_min_tick(value: Option<&str>, has_replay: bool) -> Result<u64, String> {
    match value {
        None => Ok(0),
        Some(value) if has_replay => value
            .parse::<u64>()
            .ok()
            .filter(|tick| (1..=2400).contains(tick))
            .ok_or_else(|| "MODULE_ENGINE_BENCHMARK_MIN_TICK must be in 1..=2400".into()),
        Some(_) => Err("A minimum tick requires an explicit preset replay".into()),
    }
}

fn benchmark_frame_count(value: Option<&str>) -> Result<usize, String> {
    match value {
        None => Ok(BENCHMARK_FRAMES),
        Some(text) => text
            .parse::<usize>()
            .ok()
            .filter(|count| (120..=2400).contains(count))
            .ok_or_else(|| {
                "MODULE_ENGINE_BENCHMARK_FRAMES must be an integer from 120 to 2400".into()
            }),
    }
}

/// Historical eframe presentation policy for the standalone desktop diagnostic.
/// The GUI uses WGPU/DX12 on Windows and WGPU/Vulkan on Linux. This does not
/// select the game's renderer. Glow requires an explicit diagnostic request.
/// `MODULE_ENGINE_WINDOW_SYSTEM=auto|wayland|x11` selects Linux window creation
/// independently from the GPU backend.
pub fn native_options(viewport: egui::ViewportBuilder) -> Result<eframe::NativeOptions, String> {
    let policy = requested_gui_policy()?;
    if policy.platform == GuiPlatform::Linux {
        validate_linux_display(
            policy.window_system,
            env_present("WAYLAND_DISPLAY") || env_present("WAYLAND_SOCKET"),
            env_present("DISPLAY"),
        )?;
    }
    eprintln!("ModuleEngine GUI requested: {policy:?}; game renderer is independent");
    let mut options = native_options_for(viewport, policy);
    if !gui_vsync_requested()? {
        // Developer benchmarks measure engine cost rather than display cadence.
        options.glow_options.vsync = false;
        options.wgpu_options.surface.present_mode = eframe::wgpu::PresentMode::AutoNoVsync;
        eprintln!("ModuleEngine GUI presentation: vsync disabled by MODULE_ENGINE_GUI_VSYNC=off");
    }
    Ok(options)
}

/// `MODULE_ENGINE_GUI_VSYNC=off` disables GUI presentation vsync. Unset or
/// `on` keeps the default. Benchmarks use it so window cadence does not cap
/// measured frame intervals at the monitor refresh rate.
pub fn gui_vsync_requested() -> Result<bool, String> {
    match env_option("MODULE_ENGINE_GUI_VSYNC")?.as_deref() {
        None | Some("on") => Ok(true),
        Some("off") => Ok(false),
        Some(other) => Err(format!(
            "MODULE_ENGINE_GUI_VSYNC must be on or off, got {other}"
        )),
    }
}

/// Standalone benchmark commands and the series launcher share this switch.
pub fn benchmark_profiling_enabled() -> Result<bool, String> {
    match env_option("MODULE_ENGINE_BENCHMARK_PROFILING")?.as_deref() {
        None | Some("on") => Ok(true),
        Some("off") => Ok(false),
        Some(_) => Err("MODULE_ENGINE_BENCHMARK_PROFILING must be on or off".into()),
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum GuiPlatform {
    Windows,
    Linux,
    Other,
}
impl GuiPlatform {
    fn current() -> Self {
        if cfg!(target_os = "windows") {
            Self::Windows
        } else if cfg!(target_os = "linux") {
            Self::Linux
        } else {
            Self::Other
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum WindowSystem {
    Auto,
    Wayland,
    X11,
}
impl WindowSystem {
    fn name(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Wayland => "wayland",
            Self::X11 => "x11",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct GuiPolicy {
    platform: GuiPlatform,
    renderer: eframe::Renderer,
    window_system: WindowSystem,
}
impl GuiPolicy {
    fn gpu_backend(self) -> &'static str {
        match (self.renderer, self.platform) {
            (eframe::Renderer::Glow, _) => "OpenGL",
            (eframe::Renderer::Wgpu, GuiPlatform::Windows) => "DX12",
            (eframe::Renderer::Wgpu, GuiPlatform::Linux) => "Vulkan",
            (eframe::Renderer::Wgpu, GuiPlatform::Other) => "platform default",
        }
    }
}

fn env_option(name: &str) -> Result<Option<String>, String> {
    match std::env::var(name) {
        Ok(value) => Ok(Some(value)),
        Err(std::env::VarError::NotPresent) => Ok(None),
        Err(error) => Err(format!("{name}: {error}")),
    }
}

fn env_present(name: &str) -> bool {
    std::env::var_os(name).is_some_and(|value| !value.is_empty())
}

fn requested_gui_policy() -> Result<GuiPolicy, String> {
    gui_policy_for(
        GuiPlatform::current(),
        env_option("MODULE_ENGINE_GUI_BACKEND")?.as_deref(),
        env_option("MODULE_ENGINE_WINDOW_SYSTEM")?.as_deref(),
        std::env::var_os("EFRAME_SCREENSHOT_TO").is_some(),
    )
}

fn gui_policy_for(
    platform: GuiPlatform,
    requested_renderer: Option<&str>,
    requested_window_system: Option<&str>,
    legacy_capture: bool,
) -> Result<GuiPolicy, String> {
    let renderer = match requested_renderer {
        Some("glow") => eframe::Renderer::Glow,
        Some("wgpu") => eframe::Renderer::Wgpu,
        Some(_) => {
            return Err(
                "The eframe diagnostic expects MODULE_ENGINE_GUI_BACKEND=glow or wgpu".into(),
            );
        }
        None if platform == GuiPlatform::Other => eframe::Renderer::Glow,
        None => eframe::Renderer::Wgpu,
    };
    if legacy_capture && renderer == eframe::Renderer::Wgpu {
        return Err(
            "EFRAME_SCREENSHOT_TO only supports explicit MODULE_ENGINE_GUI_BACKEND=glow diagnostics; use MODULE_ENGINE_UI_SCREENSHOT_TO for a native Editor screenshot."
                .into(),
        );
    }
    let window_system = match requested_window_system {
        None | Some("auto") => WindowSystem::Auto,
        Some("wayland") => WindowSystem::Wayland,
        Some("x11") => WindowSystem::X11,
        Some(_) => {
            return Err("MODULE_ENGINE_WINDOW_SYSTEM must be auto, wayland, or x11".into());
        }
    };
    if platform != GuiPlatform::Linux && window_system != WindowSystem::Auto {
        return Err("MODULE_ENGINE_WINDOW_SYSTEM=wayland|x11 is only supported on Linux".into());
    }
    Ok(GuiPolicy {
        platform,
        renderer,
        window_system,
    })
}

fn validate_linux_display(
    window_system: WindowSystem,
    has_wayland: bool,
    has_x11: bool,
) -> Result<(), String> {
    let available = match window_system {
        WindowSystem::Auto => has_wayland || has_x11,
        WindowSystem::Wayland => has_wayland,
        WindowSystem::X11 => has_x11,
    };
    if available {
        return Ok(());
    }
    Err(format!(
        "Linux GUI window-system={} is unavailable: Wayland requires WAYLAND_DISPLAY or WAYLAND_SOCKET; X11 requires DISPLAY. Run in a graphical session (headless package checks do not require a window).",
        window_system.name()
    ))
}

fn native_options_for(viewport: egui::ViewportBuilder, policy: GuiPolicy) -> eframe::NativeOptions {
    let mut options = eframe::NativeOptions {
        viewport,
        renderer: policy.renderer,
        ..Default::default()
    };
    if let eframe::egui_wgpu::WgpuSetup::CreateNew(setup) = &mut options.wgpu_options.wgpu_setup {
        // Restrict GUI presentation to the verified platform path. WGPU_BACKEND
        // must not silently override Windows DX12 or request DX12 on Linux.
        match policy.platform {
            GuiPlatform::Windows => {
                setup.instance_descriptor.backends = eframe::wgpu::Backends::DX12;
            }
            GuiPlatform::Linux => {
                setup.instance_descriptor.backends = eframe::wgpu::Backends::VULKAN;
            }
            GuiPlatform::Other => {}
        }
    }
    #[cfg(target_os = "linux")]
    {
        use winit::platform::wayland::EventLoopBuilderExtWayland;
        use winit::platform::x11::EventLoopBuilderExtX11;
        options.event_loop_builder = Some(Box::new(move |builder| match policy.window_system {
            WindowSystem::Auto => {}
            WindowSystem::Wayland => {
                builder.with_wayland();
            }
            WindowSystem::X11 => {
                builder.with_x11();
            }
        }));
    }
    options
}

/// Preserve the original framework error with the requested platform policy.
/// This adds useful context when no surface, display server, or GPU is available;
/// it never retries through a different presentation backend.
pub fn gui_startup_error(error: impl std::fmt::Display) -> String {
    let request = requested_gui_policy()
        .map(|policy| {
            format!(
                "renderer={:?}, GPU={}, window-system={}",
                policy.renderer,
                policy.gpu_backend(),
                policy.window_system.name()
            )
        })
        .unwrap_or_else(|error| format!("invalid GUI configuration: {error}"));
    let hint = if cfg!(target_os = "linux") {
        "Check the selected Wayland/X11 session and a native Vulkan-capable GPU driver/ICD."
    } else if cfg!(target_os = "windows") {
        "The default Windows GUI requires a DX12 adapter and driver."
    } else {
        "Check the native graphics adapter and window system."
    };
    format!("ModuleEngine GUI initialization failed ({request}): {error}. {hint}")
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct GuiGraphicsInfo {
    pub renderer: &'static str,
    pub backend: Option<String>,
    pub adapter_name: Option<String>,
    pub window_system: Option<String>,
    pub requested_renderer: Option<String>,
    pub requested_gpu_backend: Option<String>,
    pub requested_window_system: Option<String>,
    pub gl_vendor: Option<String>,
    pub gl_renderer: Option<String>,
}

pub fn window_graphics(
    window: &module_engine_native_ui::Window,
    bridge: &module_engine_native_ui::FrameBridge,
) -> GuiGraphicsInfo {
    use eframe::wgpu::rwh::{HasDisplayHandle, RawDisplayHandle};
    let info = GuiGraphicsInfo {
        renderer: "Ash",
        backend: Some("Vulkan".into()),
        adapter_name: Some(bridge.adapter.clone()),
        window_system: window.display_handle().ok().map(|h| {
            match h.as_raw() {
                RawDisplayHandle::Wayland(_) => "Wayland",
                RawDisplayHandle::Xlib(_) | RawDisplayHandle::Xcb(_) => "X11",
                RawDisplayHandle::Windows(_) => "Windows",
                _ => "Other",
            }
            .into()
        }),
        requested_renderer: Some("Ash".into()),
        requested_gpu_backend: Some("Vulkan".into()),
        requested_window_system: Some(
            std::env::var("MODULE_ENGINE_WINDOW_SYSTEM").unwrap_or_else(|_| "auto".into()),
        ),
        ..Default::default()
    };
    eprintln!("ModuleEngine GUI initialized: {info:?}");
    info
}

/// Record the initialized adapter and display handle separately from requests.
pub fn report_graphics(cc: &eframe::CreationContext<'_>) -> GuiGraphicsInfo {
    use eframe::wgpu::rwh::{HasDisplayHandle, RawDisplayHandle};
    let mut graphics = if let Some(state) = &cc.wgpu_render_state {
        let adapter = state.adapter.get_info();
        GuiGraphicsInfo {
            renderer: "Wgpu",
            backend: Some(format!("{:?}", adapter.backend)),
            adapter_name: Some(adapter.name),
            ..Default::default()
        }
    } else if let Some(gl) = &cc.gl {
        use eframe::glow::HasContext;
        let vendor = unsafe { gl.get_parameter_string(eframe::glow::VENDOR) };
        let renderer = unsafe { gl.get_parameter_string(eframe::glow::RENDERER) };
        GuiGraphicsInfo {
            renderer: "Glow",
            backend: Some("OpenGL".into()),
            adapter_name: Some(renderer.clone()),
            gl_vendor: Some(vendor),
            gl_renderer: Some(renderer),
            ..Default::default()
        }
    } else {
        GuiGraphicsInfo {
            renderer: "Unknown",
            ..Default::default()
        }
    };
    graphics.window_system = cc.display_handle().ok().map(|handle| {
        match handle.as_raw() {
            RawDisplayHandle::Windows(_) => "Windows",
            RawDisplayHandle::Wayland(_) => "Wayland",
            RawDisplayHandle::Xlib(_) | RawDisplayHandle::Xcb(_) => "X11",
            RawDisplayHandle::AppKit(_) => "AppKit",
            _ => "Other",
        }
        .into()
    });
    if let Ok(policy) = requested_gui_policy() {
        graphics.requested_renderer = Some(format!("{:?}", policy.renderer));
        graphics.requested_gpu_backend = Some(policy.gpu_backend().into());
        graphics.requested_window_system = Some(policy.window_system.name().into());
    }
    eprintln!("ModuleEngine GUI initialized: {graphics:?}");
    graphics
}

/// Build a Player host before opening its native window. Windows host/tool
/// discovery may initialize an MTA, while winit's window thread requires an STA.
/// Keep that preparation on its own joined thread; the GUI retains its normal
/// drag-and-drop and the completed host still moves to the existing GameWorker.
pub fn prepare_host(
    prepare: impl FnOnce() -> Result<GameHost, String> + Send,
) -> Result<GameHost, String> {
    let prepare = || {
        let mut host = prepare()?;
        host.services.prepare_for_play();
        Ok(host)
    };
    #[cfg(windows)]
    {
        prepare_on_host_thread(prepare)
    }
    #[cfg(not(windows))]
    {
        prepare()
    }
}

#[cfg(windows)]
fn prepare_on_host_thread<T: Send>(
    prepare: impl FnOnce() -> Result<T, String> + Send,
) -> Result<T, String> {
    std::thread::scope(|scope| {
        std::thread::Builder::new()
            .name("Player host preparation".into())
            .spawn_scoped(scope, prepare)
            .map_err(|error| format!("Start Player host preparation: {error}"))?
            .join()
            .unwrap_or_else(|_| Err("Player host preparation panicked".into()))
    })
}

pub fn run_host(host: GameHost) -> Result<(), String> {
    run_window(host, WindowUi::default())
}

/// Run a native game with its own controls and HUD. Bind before preparing
/// the window or advancing a capture tick so an invalid owner has no effects.
pub fn run_host_with_ui(host: GameHost, source: UiContribution) -> Result<(), String> {
    let bindings = WindowUi::bind(&host, source)?;
    run_window(host, bindings)
}

fn run_window(mut host: GameHost, bindings: WindowUi) -> Result<(), String> {
    let title = host.accepted_document().name.clone();
    let viewport = egui::ViewportBuilder::default()
        .with_title(title)
        .with_inner_size([1280., 720.])
        .with_min_inner_size([800., 450.]);
    // eframe's diagnostic capture exits after two UI frames, which can both
    // precede the first fixed tick. Advance the real simulation once so a
    // capture can verify the HUD for an authored combat fixture.
    if std::env::var_os("EFRAME_SCREENSHOT_TO").is_some() {
        let mut input = GameInput::default();
        if std::env::var_os("MODULE_ENGINE_CAPTURE_ATTACK").is_some() {
            input = bindings.capture_input(host.presentation_id(), host.session.state());
        }
        host.step(1. / 60., &input)?;
        if !input.actions.is_empty() {
            input.actions.clear();
            input.action_values.clear();
            for _ in 0..2 {
                host.step(1. / 60., &input)?;
            }
        }
    }
    module_engine_native_ui::run(
        host.backend_root.clone(),
        viewport,
        move |ctx, window, bridge| {
            configure_style(ctx);
            window_graphics(window, &bridge);
            let bridge = Arc::new(GpuPresentationBridge::window(bridge));
            let mut player = Player::new_with_target(host, ctx, None, Some(bridge.target()));
            player.bindings = bindings;
            player.gpu_bridge = Some(bridge);
            player.request_viewport(window.inner_size().into());
            if std::env::var_os("EFRAME_SCREENSHOT_TO").is_some() {
                player.prepare_capture()?;
            }
            Ok(Box::new(player))
        },
    )
}

/// Measure the shipping Player path including framework texture upload and
/// presentation cadence. The UI closes itself after 30 + 120 completed frames.
pub fn run_benchmark_host(host: GameHost, folder: &Path) -> Result<(), String> {
    run_benchmark_with_pacing(host, folder, false)
}

/// Measure the selected preset with genuine interpolated frames and Immediate presentation.
pub fn run_benchmark_with_pacing(
    mut host: GameHost,
    folder: &Path,
    uncapped: bool,
) -> Result<(), String> {
    if uncapped {
        host.enable_uncapped_presentation();
    }
    // Detailed profiling can change the submission path. Preset measurements
    // default to the shipping path and still honor an explicit profiling request.
    let frame_profiling = if uncapped && env_option("MODULE_ENGINE_BENCHMARK_PROFILING")?.is_none()
    {
        false
    } else {
        benchmark_profiling_enabled()?
    };
    host.set_frame_profiling(frame_profiling);
    let target_frames =
        benchmark_frame_count(env_option("MODULE_ENGINE_BENCHMARK_FRAMES")?.as_deref())?;
    let arm_mode = benchmark_arm_mode(env_option("MODULE_ENGINE_BENCHMARK_ARM")?.as_deref())?;
    let replay = if uncapped {
        env_option("MODULE_ENGINE_BENCHMARK_REPLAY")?
            .as_deref()
            .map(benchmark_replay::Replay::read)
            .transpose()?
            .map(Arc::new)
    } else {
        None
    };
    let min_tick = benchmark_min_tick(
        env_option("MODULE_ENGINE_BENCHMARK_MIN_TICK")?.as_deref(),
        replay.is_some(),
    )?;
    std::fs::create_dir_all(folder).map_err(|e| e.to_string())?;
    let folder = folder.canonicalize().map_err(|e| e.to_string())?;
    let captures = gpu_path_evidence::Captures::parse(
        env_option("MODULE_ENGINE_BENCH_CAPTURE_TICKS")?.as_deref(),
    )?;
    if captures.active()
        && (replay.is_none()
            || env_option("MODULE_ENGINE_BENCH_GPU_EVIDENCE")?.as_deref() != Some("1"))
    {
        return Err("Capture ticks require a preset replay with GPU evidence".into());
    }
    let stand = env_option("MODULE_ENGINE_BENCH_STAND_CONFIG")?
        .as_deref()
        .map(|path| stand_control::Control::read(path, &folder))
        .transpose()?;
    if stand.is_some() && min_tick != 0 {
        return Err("Stand coverage and minimum-tick replay are separate completion modes".into());
    }
    if stand.is_some() && (!uncapped || replay.is_none() || arm_mode != BenchmarkArmMode::Automatic)
    {
        return Err("Stand control requires automatic preset replay".into());
    }
    if stand.as_ref().is_some_and(|s| s.config.diagnostic_lockstep) && !captures.active() {
        return Err("Diagnostic lockstep requires explicit capture ticks".into());
    }
    if let (Some(control), Some(track)) = (&stand, &replay) {
        if track.available_ticks() < (control.config.through_tick + 15) as usize {
            return Err("Stand replay lacks the required 15-tick completion tail".into());
        }
        track.configure_stand(control.config.diagnostic_lockstep);
    }
    let project_evidence = project_evidence(host.accepted_document())?;
    let model_paths: BTreeSet<_> = host.session.asset_bindings().into_values().collect();
    let outcome = Arc::new(Mutex::new(None));
    let returned = Arc::clone(&outcome);
    let viewport = egui::ViewportBuilder::default()
        .with_title("ModuleEngine / Native Player benchmark")
        .with_inner_size([1920., 1080.])
        .with_min_inner_size([640., 360.])
        .with_decorations(false)
        .with_position([0., 0.]);
    module_engine_native_ui::run_with_options(
        host.backend_root.clone(),
        viewport,
        module_engine_native_ui::WindowOptions {
            require_immediate: uncapped,
            ..Default::default()
        },
        move |ctx, window, bridge| {
            configure_style(ctx);
            let scale = window.scale_factor() as f32;
            ctx.send_viewport_cmd(egui::ViewportCommand::InnerSize(Vec2::new(
                1920. / scale,
                1080. / scale,
            )));
            let monitor = window.current_monitor();
            let monitor_size = monitor.as_ref().map(|m| m.size().into());
            let refresh_millihertz = monitor.as_ref().and_then(|m| m.refresh_rate_millihertz());
            let window_for_size = window.clone();
            let physical_size: Box<dyn Fn() -> Option<[u32; 2]>> =
                Box::new(move || Some(window_for_size.inner_size().into()));
            let own_window = window.clone();
            let own_window_ready: Box<dyn Fn() -> bool> = Box::new(move || {
                own_window.has_focus()
                    && own_window.is_visible() == Some(true)
                    && own_window.is_minimized() != Some(true)
            });
            if let Some(control) = &stand {
                control.announce(format!("{:?}", window.id()))?;
            }
            let gui_graphics = window_graphics(window, &bridge);
            present_mode::record_window_mode(bridge.present_mode);
            let benchmark_started = Instant::now();
            let bridge = Arc::new(GpuPresentationBridge::window(bridge));
            let mut player = Player::new_with_target(
                host,
                ctx,
                Some(NativeBenchmark {
                    replay,
                    own_window_ready,
                    armed: stand.is_none() && arm_mode == BenchmarkArmMode::Automatic,
                    stand,
                    project_evidence,
                    uncapped,
                    frame_profiling,
                    target_frames,
                    min_tick,
                    exit_start: None,
                    folder,
                    outcome,
                    physical_size,
                    monitor_size,
                    refresh_millihertz,
                    started: benchmark_started,
                    waiting_started: benchmark_started,
                    arm_mode,
                    arm_wait_ms: (arm_mode == BenchmarkArmMode::Automatic).then_some(0.),
                    previous: None,
                    completed: 0,
                    presented_tick_bounds: None,
                    samples: vec![],
                    model_paths,
                    game_frames: vec![],
                    observed_game_frames: vec![],
                    captures,
                    window_presents: WindowPresentations::from_environment(),
                    frame_ages_ms: vec![],
                    missing_completion_timestamps: 0,
                    presentations: vec![],
                    seen_presentations: BTreeSet::new(),
                    last_presentation: None,
                    missing_frame_metadata: 0,
                    invalid_presentation_metadata: 0,
                    repeated_frame_identities: 0,
                    invalid_completion_timestamps: 0,
                    finished: false,
                    gui_graphics,
                }),
                Some(bridge.target()),
            );
            player.gpu_bridge = Some(bridge);
            player.request_viewport(window.inner_size().into());
            Ok(Box::new(player))
        },
    )?;
    returned
        .lock()
        .map_err(|_| "Benchmark result lock poisoned".to_string())?
        .take()
        .unwrap_or_else(|| Err("Native benchmark closed without a report".into()))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SaveCloseMode {
    Direct,
    Synchronous,
    Background,
}

struct Player {
    previous_ui_seconds: Option<f32>,
    bindings: WindowUi,
    worker: GameWorker,
    snapshot: Option<Arc<GameSnapshot>>,
    texture: Option<egui::TextureHandle>,
    gpu_texture: GpuTexture,
    gpu_bridge: Option<Arc<GpuPresentationBridge>>,
    displayed_camera: Option<module_engine_core::Camera>,
    displayed_settings: module_engine_core::ScriptSettingsSnapshot,
    uploaded: Option<Arc<module_engine_core::Frame>>,
    pending_commands: VecDeque<WorkerCommand>,
    requested_viewport: Option<[u32; 2]>,
    image_trace: Option<image_trace::ImageTrace>,
    pending_inputs: VecDeque<GameInput>,
    aim_input: GameInput,
    error: Option<String>,
    last_ui_frame: Option<u64>,
    benchmark: Option<NativeBenchmark>,
    save_close: Option<u64>,
    // The return button can clear the request before this pass is presented.
    save_close_frame: bool,
    next_save_close: u64,
    save_close_permitted: bool,
    save_notice_right: bool,
    benchmark_ready_to_finish: bool,
    save_close_retry_sent: bool,
    save_mode: SaveCloseMode,
}
impl Player {
    fn request_viewport(&mut self, size: [u32; 2]) {
        if self.requested_viewport == Some(size) {
            return;
        }
        self.pending_commands
            .retain(|command| !matches!(command, WorkerCommand::SetViewport { .. }));
        self.pending_commands.push_back(WorkerCommand::SetViewport {
            width: size[0] as usize,
            height: size[1] as usize,
        });
        self.requested_viewport = Some(size);
    }
    fn prepare_capture(&mut self) -> Result<(), String> {
        let deadline = Instant::now() + std::time::Duration::from_secs(10);
        loop {
            self.dispatch(GameInput::default());
            if let Some(snapshot) = self.worker.latest() {
                if let Some(error) = snapshot.fault.as_ref().or(snapshot.render_error.as_ref()) {
                    return Err(error.clone());
                }
                if snapshot.frame.is_some() {
                    self.snapshot = Some(snapshot);
                    return Ok(());
                }
            }
            if !self.worker.is_alive() || Instant::now() >= deadline {
                return Err("Diagnostic Player did not produce its first game frame".into());
            }
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
    }

    #[cfg(all(test, feature = "arpg"))]
    fn new(host: GameHost, ctx: &egui::Context, benchmark: Option<NativeBenchmark>) -> Self {
        Self::new_with_target(host, ctx, benchmark, None)
    }

    fn new_with_target(
        host: GameHost,
        ctx: &egui::Context,
        benchmark: Option<NativeBenchmark>,
        target: Option<Arc<dyn module_engine_core::PresentationTarget>>,
    ) -> Self {
        let save_mode = if host.background_saves_enabled() {
            SaveCloseMode::Background
        } else if host.services.requires_save_confirmation() {
            SaveCloseMode::Synchronous
        } else {
            SaveCloseMode::Direct
        };
        let waiting_for_stand = benchmark.as_ref().is_some_and(|b| b.stand.is_some());
        Self {
            previous_ui_seconds: None,
            bindings: WindowUi::default(),
            worker: GameWorker::spawn_with_input_replay(
                host,
                target,
                Some({
                    let ctx = ctx.clone();
                    std::sync::Arc::new(move || ctx.request_repaint())
                }),
                benchmark
                    .as_ref()
                    .and_then(|b| b.replay.clone())
                    .map(|track| {
                        track as Arc<dyn module_engine_host::game_worker::FixedInputReplay>
                    }),
            ),
            snapshot: None,
            texture: None,
            gpu_texture: GpuTexture::default(),
            gpu_bridge: None,
            displayed_camera: None,
            displayed_settings: Default::default(),
            uploaded: None,
            pending_commands: if waiting_for_stand {
                VecDeque::new()
            } else {
                VecDeque::from([WorkerCommand::SetPlaying(true)])
            },
            requested_viewport: None,
            image_trace: image_trace::ImageTrace::from_environment(),
            pending_inputs: VecDeque::new(),
            aim_input: GameInput::default(),
            error: None,
            last_ui_frame: None,
            benchmark,
            save_close: None,
            save_close_frame: false,
            next_save_close: 0,
            save_close_permitted: false,
            save_notice_right: false,
            benchmark_ready_to_finish: false,
            save_close_retry_sent: false,
            save_mode,
        }
    }

    fn dispatch(&mut self, input: GameInput) {
        let input = if self.save_close.is_some()
            || self.benchmark.as_ref().is_some_and(|b| b.replay.is_some())
        {
            GameInput::default()
        } else {
            input
        };
        // Retain edge inputs while the bounded actor mailbox is full. Held
        // movement is always sent after the retained edges with its latest value.
        if input.restart {
            // R cancels the old local queue too. Placing it behind an edge
            // rejected by a full fault-latched mailbox would make recovery
            // unreachable, despite the actor's priority restart protocol.
            self.pending_inputs.clear();
            self.pending_inputs.push_back(input.clone());
        } else if !input.actions.is_empty() {
            if self.pending_inputs.len() < 128 {
                self.pending_inputs.push_back(input.clone());
            } else {
                self.error = Some("Input queue overloaded; wait for the simulation".into());
            }
        }
        while let Some(command) = self.pending_commands.pop_front() {
            if let Err(command) = self.worker.try_command(command) {
                self.pending_commands.push_front(command);
                break;
            }
        }
        while let Some(edge) = self.pending_inputs.pop_front() {
            if let Err(edge) = self.worker.submit_input(edge) {
                self.pending_inputs.push_front(edge);
                break;
            }
        }
        let mut held = input;
        held.actions.clear();
        held.action_values.clear();
        held.restart = false;
        // A contended tiny mailbox is retried on the next UI frame; it never
        // locks the UI behind a running script, renderer or state query.
        let _ = self.worker.submit_input(held);
    }
}
/// Successful pixels clear only the renderer's own previous diagnostic. A
/// newer simulation/Custom error must remain visible in both Player and Game.
pub fn update_render_diagnostic(
    error: &mut Option<String>,
    render_error: &mut Option<String>,
    result: Result<(), String>,
) {
    match result {
        Err(message) => {
            *render_error = Some(message.clone());
            *error = Some(message);
        }
        Ok(()) => {
            if render_error.is_some() && error.as_ref() == render_error.as_ref() {
                *error = None;
            }
            *render_error = None;
        }
    }
}
impl Player {
    fn request_close(&mut self, ctx: &egui::Context) {
        if self.save_mode == SaveCloseMode::Direct || self.save_close_permitted {
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        } else if self.save_close.is_none() {
            self.next_save_close += 1;
            self.save_close = Some(self.next_save_close);
            self.save_close_retry_sent = false;
            self.pending_inputs.clear();
            self.pending_commands
                .push_back(WorkerCommand::BeginSaveClose {
                    request: self.next_save_close,
                });
        }
    }

    /// This runs even while minimized or paused, before shell shutdown retires services.
    fn save_ui(&mut self, ctx: &egui::Context) {
        if self.save_mode == SaveCloseMode::Direct {
            return;
        }
        if ctx.input(|input| input.viewport().close_requested()) && !self.save_close_permitted {
            self.request_close(ctx);
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
        }
        self.save_close_frame = self.save_close.is_some();
        if !self.save_close_frame && self.save_mode == SaveCloseMode::Synchronous {
            return;
        }
        let snapshot = self.snapshot.clone();
        let diagnostics = snapshot
            .as_ref()
            .map(|snapshot| &snapshot.service_diagnostics);
        let background = diagnostics
            .and_then(|diagnostics| diagnostics.as_object())
            .is_some_and(|services| {
                services
                    .values()
                    .any(|service| service["mode"] == "background")
            });
        let pending = snapshot
            .as_ref()
            .is_none_or(|snapshot| snapshot.services_pending);
        let unsaved = snapshot
            .as_ref()
            .is_none_or(|snapshot| snapshot.services_unsaved);
        let error = (!self.worker.is_alive())
            .then(|| "Game worker stopped before save completion could be confirmed".to_owned())
            .or_else(|| {
                diagnostics
                    .and_then(|diagnostics| diagnostics.as_object())
                    .and_then(|services| {
                        services
                            .values()
                            .filter(|service| {
                                service["mode"] == "background"
                                    || (service["mode"] == "sync" && service["unsaved"] == true)
                            })
                            .find_map(|service| service["last_error"].as_str().map(str::to_owned))
                    })
            });
        let acknowledged = self.save_close.is_some()
            && snapshot
                .as_ref()
                .is_some_and(|snapshot| snapshot.save_close_request == self.save_close);
        // A full queue did not accept the latest desired snapshot. Submit it once
        // after earlier accepted work drains; genuine write failures require Retry.
        if acknowledged
            && !pending
            && unsaved
            && !self.save_close_retry_sent
            && diagnostics.is_some_and(can_retry_saves_on_close)
        {
            self.save_close_retry_sent = true;
            self.pending_commands.push_back(WorkerCommand::RetrySaves);
        }
        if acknowledged && !pending && !unsaved && error.is_none() {
            if self.benchmark_ready_to_finish
                && let Some(benchmark) = &mut self.benchmark
            {
                benchmark.finish(snapshot.as_deref(), self.error.as_deref(), None);
            }
            self.save_close_permitted = true;
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            return;
        }
        if self.save_close.is_some() {
            let may_retry = acknowledged
                && !pending
                && self.worker.is_alive()
                && diagnostics
                    .and_then(|d| d.as_object())
                    .is_some_and(|services| {
                        services.values().any(|service| {
                            (service["mode"] == "sync" && service["retry_available"] == true)
                                || (service["mode"] == "background"
                                    && (service["unsaved"] == true
                                        || !service["last_error"].is_null()))
                        })
                    });
            egui::Window::new("Saving before exit")
                .collapsible(false).resizable(false).show(ctx, |ui| {
                    ui.label("The game is paused. Progress is saved only after the current revision is confirmed.");
                    ui.label(if pending { "Saving…" } else { "Current progress has not been confirmed." });
                    if let Some(error) = &error { ui.colored_label(egui::Color32::LIGHT_RED, error); }
                    if ui.add_enabled(may_retry, egui::Button::new("Retry save")).clicked() {
                        self.pending_commands.push_back(WorkerCommand::RetrySaves);
                    }
                    // A completed measurement or interrupted run requests closure
                    // on every frame. Returning would immediately reopen this dialog.
                    if self.benchmark_ready_to_finish || self.benchmark.as_ref().is_some_and(|b| b.finished) {
                        ui.label("The benchmark has ended.");
                    } else if ui.button("Return to game").clicked() {
                        self.pending_commands.push_back(WorkerCommand::CancelSaveClose);
                        self.save_close = None;
                    }
                    if ui.button("Exit without confirmed progress").clicked() {
                        self.save_close_permitted = true;
                        ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                    }
                    ui.label("Unconfirmed progress may be lost. An in-flight publication can still finish during exit.");
                });
        } else if background
            && save_notice(
                ctx,
                pending,
                unsaved,
                error.as_deref(),
                &mut self.save_notice_right,
            )
        {
            self.pending_commands.push_back(WorkerCommand::RetrySaves);
        }
        if self.save_close.is_some() {
            self.dispatch(GameInput::default());
            ctx.request_repaint_after(Duration::from_millis(10));
        }
    }

    fn update_logic(&mut self, ctx: &egui::Context) {
        if self.save_mode != SaveCloseMode::Direct
            && ctx.input(|input| input.viewport().close_requested())
            && !self.save_close_permitted
        {
            self.request_close(ctx);
        }
        // Suspend graph rendering while minimized. A restored window
        // requests its actual canvas extent on the next draw.
        if ctx.input(|i| i.viewport().minimized == Some(true)) {
            self.request_viewport([0, 0]);
            self.dispatch(GameInput::default());
        }
        self.snapshot = self.worker.latest();
        if self.requested_viewport == Some([0, 0])
            && let Some(trace) = &mut self.image_trace
        {
            trace.record(
                Rect::from_min_size(Pos2::ZERO, Vec2::ZERO),
                ctx.pixels_per_point(),
                self.requested_viewport,
                self.uploaded.as_deref(),
                self.snapshot
                    .as_ref()
                    .map(|snapshot| snapshot.renderer_performance.render_calls),
            );
        }
        if let Some(benchmark) = &mut self.benchmark {
            if let Some(control) = &mut benchmark.stand {
                let now = Instant::now();
                if control.poll(now, (benchmark.own_window_ready)()) {
                    benchmark.armed = true;
                    benchmark.started = now;
                    benchmark.arm_wait_ms =
                        Some(now.duration_since(benchmark.waiting_started).as_secs_f64() * 1000.);
                    self.pending_commands
                        .push_back(WorkerCommand::SetPlaying(true));
                }
                if let Some(reason) = control.failure.clone() {
                    benchmark.finish(
                        self.snapshot.as_deref(),
                        Some(&reason),
                        Some("Stand readiness failed"),
                    );
                }
            }
            if !benchmark.finished
                && !self.benchmark_ready_to_finish
                && let Some(reason) = benchmark.watchdog_reason(Instant::now())
            {
                benchmark.finish(
                    self.snapshot.as_deref(),
                    self.error.as_deref(),
                    Some(reason),
                );
            }
            if benchmark.finished {
                self.request_close(ctx);
            }
        }
    }

    fn draw_native(&mut self, ui: &mut egui::Ui, cpu_usage: Option<f32>) {
        let now = Instant::now();
        let ui_frame = ui.ctx().cumulative_frame_nr();
        let new_frame = self.last_ui_frame != Some(ui_frame);
        let snapshot = self.worker.latest();
        self.snapshot = snapshot.clone();
        if !self.worker.is_alive() {
            self.error = Some("Game worker stopped unexpectedly".into());
        }
        if new_frame {
            self.last_ui_frame = Some(ui_frame);
            if let Some(benchmark) = &mut self.benchmark {
                benchmark.observe_arm_key(ui, now);
                benchmark.complete_previous(now, cpu_usage);
                if benchmark.completion_reached(snapshot.as_deref()) {
                    if benchmark.min_tick != 0 {
                        benchmark
                            .exit_start
                            .get_or_insert_with(|| (Instant::now(), std::time::SystemTime::now()));
                    }
                    if self.save_mode != SaveCloseMode::Direct {
                        self.benchmark_ready_to_finish = true;
                        self.request_close(ui.ctx());
                        return;
                    }
                    benchmark.finish(snapshot.as_deref(), self.error.as_deref(), None);
                    self.request_close(ui.ctx());
                    return;
                }
            }
        }
        let mut sample = None;
        let mut hud_ms = 0.;
        egui::CentralPanel::default()
            .frame(egui::Frame::NONE)
            .show(ui, |ui| {
                let (rect, response) = ui.allocate_exact_size(ui.available_size(), Sense::click());
                let size = physical_game_size(
                    rect,
                    ui.ctx().pixels_per_point(),
                    ui.input(|i| i.viewport().minimized == Some(true)),
                );
                self.request_viewport(size);
                let camera = self
                    .displayed_camera
                    .or_else(|| snapshot.as_ref().map(|s| s.camera))
                    .unwrap_or_default();
                let presentation = snapshot
                    .as_ref()
                    .and_then(|snapshot| snapshot.presentation_ids.first())
                    .map(String::as_str);
                let mut input = GameInput::default();
                if !self.bindings.owns_window_controls(presentation)
                    && !egui::Popup::is_any_open(ui.ctx())
                    && ui.input(|i| i.focused && i.key_pressed(egui::Key::Escape))
                {
                    self.request_close(ui.ctx());
                }
                if new_frame {
                    if ui.input(|i| !i.focused) {
                        input = GameInput::default();
                    }
                    let dispatch_ms = 0.;
                    let mut conversion_ms = 0.;
                    let mut fresh_frame = false;
                    let mut texture_update_attempted = false;
                    let mut observed_at = None;
                    let mut presentation_error = None;
                    if let Some(snapshot) = &snapshot {
                        if let Some(frame) = &snapshot.frame
                            && self
                                .uploaded
                                .as_ref()
                                .is_none_or(|old| !Arc::ptr_eq(old, frame))
                        {
                            let started = Instant::now();
                            texture_update_attempted = true;
                            match update_presented_texture(
                                ui,
                                &mut self.texture,
                                &mut self.gpu_texture,
                                self.gpu_bridge.as_deref(),
                                frame,
                            ) {
                                Ok(true) => {
                                    observed_at = Some(started);
                                    self.uploaded = Some(Arc::clone(frame));
                                    self.displayed_camera = Some(snapshot.camera);
                                    self.displayed_settings = snapshot.frame_settings.clone();
                                    fresh_frame = true;
                                }
                                Ok(false) => {}
                                Err(error) => presentation_error = Some(error),
                            }
                            conversion_ms = started.elapsed().as_secs_f64() * 1000.;
                        }
                        self.error = snapshot
                            .fault
                            .clone()
                            .or_else(|| snapshot.preparation_error.clone())
                            .or_else(|| snapshot.render_error.clone())
                            .or(presentation_error)
                            .or_else(|| {
                                // A status-aware source owns current service
                                // diagnostics and recovery. Historical Activity
                                // failures must not survive a successful reset
                                // as an unrecoverable overlay on that game.
                                if self.bindings.owns_window_controls(presentation) {
                                    return None;
                                }
                                snapshot
                                    .activity
                                    .iter()
                                    .rev()
                                    .find(|activity| {
                                        activity.state
                                            == module_engine_host::activity::ActivityState::Failed
                                    })
                                    .and_then(|activity| activity.error.clone())
                            })
                            .or_else(|| {
                                (!self.worker.is_alive())
                                    .then(|| "Game worker stopped unexpectedly".to_owned())
                            });
                        if let Some(benchmark) = &mut self.benchmark {
                            if benchmark.window_presents.path_evidence.enabled
                                && (benchmark.armed || benchmark.stand.is_some())
                                && !benchmark.finished
                                && texture_update_attempted
                                && let Some(frame) = &snapshot.frame
                            {
                                let input = snapshot.frame_presentation.as_ref().and_then(|p| {
                                    benchmark
                                        .replay
                                        .as_ref()
                                        .and_then(|r| r.input_link(p.provenance.current_tick))
                                });
                                benchmark.window_presents.path_evidence.record(
                                    frame,
                                    snapshot.frame_presentation.as_ref(),
                                    snapshot.renderer_performance,
                                    fresh_frame,
                                    benchmark.armed && benchmark.completed >= BENCHMARK_WARMUP,
                                    input,
                                );
                            }
                            let observation_index = benchmark.presentations.len();
                            benchmark.observe_game_frame(
                                observed_at.unwrap_or(now),
                                snapshot.frame_completed_at,
                                snapshot.frame_presentation.as_ref(),
                                fresh_frame,
                            );
                            if let Some(observation) =
                                benchmark.presentations.get_mut(observation_index)
                            {
                                observation.timings = snapshot
                                    .frame
                                    .as_ref()
                                    .and_then(|frame| frame.timings.clone());
                            }
                            let pixels_per_point = ui.ctx().pixels_per_point();
                            let diagnostics = crate::presentations::benchmark_diagnostics(snapshot);
                            sample = Some(NativeFrameSample {
                                started: now,
                                callback_period_ms: 0.,
                                framework_cpu_ms: None,
                                player_ui_ms: 0.,
                                ui_calls: 1,
                                step_ms: snapshot.last_step_ms,
                                render_ms: snapshot.last_render_ms,
                                dispatch_ms,
                                fresh_frame,
                                gpu_resident: snapshot
                                    .frame
                                    .as_ref()
                                    .is_some_and(|frame| frame.gpu.is_some()),
                                cpu_frame_bytes: snapshot
                                    .frame
                                    .as_ref()
                                    .map_or(0, |frame| frame.rgba.len()),
                                renderer_performance: snapshot.renderer_performance,
                                gpu_bridge_counters: self
                                    .gpu_bridge
                                    .as_ref()
                                    .map_or_else(Default::default, |bridge| bridge.counters()),
                                game_tick: snapshot.state.tick,
                                game_time: snapshot.state.time,
                                backlog_seconds: snapshot.backlog_seconds,
                                deadline_wait_strategy: snapshot.deadline_wait_strategy,
                                deadline_wait_error: snapshot.deadline_wait_error.clone(),
                                conversion_enqueue_ms: conversion_ms,
                                hud_ms: 0.,
                                framebuffer_pixels: (benchmark.physical_size)(),
                                canvas_pixels: [
                                    (rect.width() * pixels_per_point).round() as u32,
                                    (rect.height() * pixels_per_point).round() as u32,
                                ],
                                pixels_per_point,
                                enemies: diagnostics.opponents.unwrap_or_default(),
                                game_status: diagnostics.status.unwrap_or_default().to_owned(),
                                reference_workload: diagnostics.reference_workload,
                                render_success: snapshot.frame.is_some()
                                    && snapshot.render_error.is_none(),
                                focused: ui.input(|i| i.focused),
                                window_visible: ui.input(|i| i.viewport().visible()),
                                user_input: self.bindings.has_input(presentation, &input),
                                had_error: self.error.is_some(),
                            });
                        }
                    }
                }
                // During an asynchronous resize retain the last good frame's
                // proportions. Input uses the same image rectangle as pixels.
                let image_rect = self
                    .uploaded
                    .as_ref()
                    .map(|frame| {
                        let size = Vec2::new(frame.width as f32, frame.height as f32);
                        let fit = (rect.width() / size.x).min(rect.height() / size.y);
                        Rect::from_center_size(rect.center(), size * fit)
                    })
                    .unwrap_or(rect);
                if let Some(texture) = presentation_texture_id(&self.texture, &self.gpu_texture) {
                    ui.painter().image(
                        texture,
                        image_rect,
                        Rect::from_min_max(Pos2::ZERO, Pos2::new(1., 1.)),
                        Color32::WHITE,
                    );
                } else {
                    ui.painter().text(
                        rect.center(),
                        egui::Align2::CENTER_CENTER,
                        "Preparing first game frame…",
                        egui::FontId::proportional(18.),
                        Color32::WHITE,
                    );
                }
                let hud_started = Instant::now();
                if let Some(trace) = &mut self.image_trace {
                    trace.record(
                        rect,
                        ui.ctx().pixels_per_point(),
                        self.requested_viewport,
                        self.uploaded.as_deref(),
                        snapshot
                            .as_ref()
                            .map(|snapshot| snapshot.renderer_performance.render_calls),
                    );
                }
                if let Some(snapshot) = &snapshot {
                    let script_ui = crate::script_ui::draw_script_ui(
                        ui,
                        rect,
                        &snapshot.script_ui,
                        &snapshot.player_settings,
                        &self.displayed_settings,
                        // A failed image remains visible in the error overlay;
                        // a valid menu must still let the player restore a choice.
                        snapshot.script_ui_error.as_deref(),
                    );
                    let aim = self.bindings.preview_aim(
                        presentation,
                        &snapshot.state,
                        &self.aim_input,
                        response.hovered() && ui.input(|i| i.focused),
                        std::env::var_os("EFRAME_SCREENSHOT_TO").is_some()
                            && std::env::var_os("MODULE_ENGINE_CAPTURE_ATTACK").is_some(),
                    );
                    let status = module_engine_core::GameUiStatus {
                        can_close_application: true,
                        services: snapshot.service_diagnostics.clone(),
                        errors: snapshot
                            .fault
                            .iter()
                            .chain(snapshot.preparation_error.iter())
                            .chain(snapshot.render_error.iter())
                            .cloned()
                            .collect(),
                    };
                    let collected = self.bindings.collect_input_with_status(
                        ui,
                        &response,
                        InputCollection {
                            id: presentation,
                            rect: image_rect,
                            state: &snapshot.state,
                            camera: self.displayed_camera.unwrap_or(snapshot.camera),
                            aim,
                            respect_editor_focus: false,
                            world_enabled: new_frame && !script_ui.blocks_world,
                        },
                        &status,
                    );
                    if collected.close_application {
                        self.request_close(ui.ctx());
                    }
                    input = collected.input;
                    input.actions.extend(script_ui.input.actions);
                    input.action_values.extend(script_ui.input.action_values);
                    // Slow game code affects simulation speed, not window event
                    // handling. Show that distinction with the measured tick cost.
                    if snapshot.last_step_ms > FRAME_BUDGET_MS || snapshot.backlog_seconds > 0.05 {
                        ui.painter().text(
                            rect.right_bottom() - Vec2::splat(16.),
                            egui::Align2::RIGHT_BOTTOM,
                            format!(
                                "Simulation: {:.1} ms / tick · backlog {:.0} ms",
                                snapshot.last_step_ms,
                                snapshot.backlog_seconds * 1000.
                            ),
                            egui::FontId::proportional(14.),
                            Color32::YELLOW,
                        );
                    }
                }
                if snapshot.is_none() && new_frame {
                    input = read_input_for(presentation, ui, &response, rect, camera, false);
                }
                hud_ms = hud_started.elapsed().as_secs_f64() * 1000.;
                if new_frame {
                    if ui.input(|i| !i.focused) {
                        input = GameInput::default();
                    }
                    self.aim_input = input.clone();
                    let started = Instant::now();
                    self.dispatch(input.clone());
                    if let Some(sample) = &mut sample {
                        sample.dispatch_ms = started.elapsed().as_secs_f64() * 1000.;
                        sample.user_input = self.bindings.has_input(presentation, &input);
                    }
                }
                if let Some(error) = &self.error {
                    ui.painter().text(
                        rect.center(),
                        egui::Align2::CENTER_CENTER,
                        if snapshot.as_ref().is_some_and(|s| s.fault.is_some()) {
                            format!("Simulation paused: {error}\nR — restart")
                        } else {
                            error.clone()
                        },
                        egui::FontId::proportional(18.),
                        Color32::LIGHT_RED,
                    );
                }
            });
        if let Some(benchmark) = &mut self.benchmark {
            if new_frame && benchmark.captures.active() && benchmark.armed {
                benchmark.captures.update(
                    ui.ctx(),
                    &benchmark.window_presents.path_evidence,
                    self.uploaded.as_ref(),
                    &benchmark.folder,
                );
            }
            if let Some(track) = &benchmark.replay
                && snapshot
                    .as_ref()
                    .and_then(|s| s.frame.as_ref())
                    .zip(self.uploaded.as_ref())
                    .is_some_and(|(frame, uploaded)| Arc::ptr_eq(frame, uploaded))
                && let Some(metadata) = snapshot
                    .as_ref()
                    .and_then(|s| s.frame_presentation.as_ref())
                && !benchmark
                    .captures
                    .waiting_for_tick(metadata.provenance.current_tick)
            {
                track.acknowledge_diagnostic_frame(metadata.provenance.current_tick);
            }
            benchmark.record_ui_pass(sample, now.elapsed().as_secs_f64() * 1000., hud_ms);
            if !benchmark.armed {
                egui::Area::new(egui::Id::new("benchmark-manual-arm"))
                    .order(egui::Order::Foreground)
                    .anchor(egui::Align2::LEFT_BOTTOM,Vec2::new(12.,-12.))
                    .show(ui.ctx(),|ui|{egui::Frame::popup(ui.style()).show(ui,|ui|{
                        ui.label(if benchmark.stand.is_some() {
                            "Stand waiting · simulation stopped; verify this window and grant start permission"
                        } else { "Benchmark waiting · play normally, then press F9 to start measurement (120 s limit)" });
                    });});
            }
        }
    }

    fn shutdown(&mut self) {
        self.worker.shutdown();
        if let Some(benchmark) = &mut self.benchmark
            && !benchmark.finished
        {
            let reason = if self.benchmark_ready_to_finish {
                "Native Player closed before save confirmation"
            } else {
                "Native Player closed before all measured frames completed"
            };
            benchmark.finish(
                self.snapshot.as_deref(),
                self.error.as_deref(),
                Some(reason),
            );
        }
    }
}
impl module_engine_native_ui::NativeApp for Player {
    fn frame_prepared(&mut self, elapsed: std::time::Duration) {
        self.previous_ui_seconds = Some(elapsed.as_secs_f32());
    }
    fn frame_presented(&mut self, frame: module_engine_native_ui::WindowPresentation) {
        if let Some(benchmark) = &mut self.benchmark {
            record_window_mode(frame.present_mode);
            if self.save_close_frame {
                return;
            }
            if benchmark.armed && !benchmark.finished && benchmark.completed >= BENCHMARK_WARMUP {
                if benchmark.stand.is_some()
                    && frame.present_elapsed.is_some()
                    && let Some(snapshot) = &self.snapshot
                    && snapshot
                        .frame
                        .as_ref()
                        .zip(self.uploaded.as_ref())
                        .is_some_and(|(source, uploaded)| Arc::ptr_eq(source, uploaded))
                    && let Some(metadata) = &snapshot.frame_presentation
                {
                    let tick = metadata.provenance.current_tick;
                    let bounds = benchmark.presented_tick_bounds.get_or_insert((tick, tick));
                    bounds.0 = bounds.0.min(tick);
                    bounds.1 = bounds.1.max(tick);
                }
                benchmark
                    .window_presents
                    .record(frame, self.uploaded.as_ref(), benchmark.started);
            }
        }
    }
    fn ui(&mut self, ui: &mut egui::Ui, _: &module_engine_native_ui::Window) {
        self.update_logic(ui.ctx());
        if !ui.ctx().input(|i| i.viewport().minimized == Some(true)) && self.save_close.is_none() {
            self.draw_native(ui, self.previous_ui_seconds);
        }
        self.save_ui(ui.ctx());
        // Winit input and GameWorker publication request immediate redraws.
        // Retry a contended mailbox promptly. The idle wake also checks for
        // worker exit and benchmark deadlines when the scene stops updating.
        let delay = if self.pending_commands.is_empty() && self.pending_inputs.is_empty() {
            Duration::from_millis(250)
        } else {
            Duration::from_millis(2)
        };
        ui.ctx().request_repaint_after(delay);
    }
    fn on_exit(&mut self) {
        self.shutdown();
    }
}
struct NativeFrameSample {
    started: Instant,
    callback_period_ms: f64,
    framework_cpu_ms: Option<f64>,
    player_ui_ms: f64,
    ui_calls: usize,
    step_ms: f64,
    render_ms: f64,
    dispatch_ms: f64,
    fresh_frame: bool,
    gpu_resident: bool,
    cpu_frame_bytes: usize,
    renderer_performance: module_engine_core::RendererPerformance,
    gpu_bridge_counters: crate::gpu_presentation::GpuPresentationCounters,
    game_tick: u64,
    game_time: f64,
    backlog_seconds: f64,
    deadline_wait_strategy: &'static str,
    deadline_wait_error: Option<String>,
    conversion_enqueue_ms: f64,
    hud_ms: f64,
    framebuffer_pixels: Option<[u32; 2]>,
    canvas_pixels: [u32; 2],
    pixels_per_point: f32,
    enemies: usize,
    game_status: String,
    reference_workload: bool,
    render_success: bool,
    focused: bool,
    window_visible: Option<bool>,
    user_input: bool,
    had_error: bool,
}

// Keep only the diagnostic labels and identities in the distributed program.
// The complete documents and the controller text belong to the tests below.
struct BenchmarkReference {
    name: &'static str,
    source: &'static str,
    game: &'static str,
}

const BENCHMARK_REFERENCES: [BenchmarkReference; 2] = [
    BenchmarkReference {
        name: "Two Arenas planar",
        source: "c7839b1ecca71f97013725cf78d713957448abf8aac0b5fb2b9fa502f213bf3c",
        game: "3ad363a9e871d3696a0434525250ebec328761d7b4365b7e30a26c154c68d4a5",
    },
    BenchmarkReference {
        name: "Two Arenas Rapier",
        source: "b6468cfd7b2d32f2e1d4df870f69f1629e4db054371ec9197bbc0dcde3fb11cf",
        game: "6bd16a90ca45788c8ff6396915b6402518ebeb9a07c0cdd9208aa61b20b7407b",
    },
];
const BENCHMARK_CONTROLLER: &str =
    "b8eeb6f76b400a3ec0b68dd910140e9e4ffb13c3616c54647d44fe93a7c1ccd5";

fn benchmark_hash(value: &impl serde::Serialize) -> Result<String, String> {
    let bytes = serde_json::to_vec(value).map_err(|error| error.to_string())?;
    Ok(module_engine_project::hash_bytes(&bytes))
}

fn benchmark_game_hash(game: &module_engine_core::GameProject) -> Result<String, String> {
    // Sort JSON objects even with preserve_order enabled downstream. Keep array
    // order, explicit nulls, numeric types and the sign of floating zero.
    let mut value = serde_json::to_value(game).map_err(|error| error.to_string())?;
    value.sort_all_objects();
    benchmark_hash(&value)
}

/// Compare the accepted authored game with a pinned source reference. External assets,
/// compiled workers and runtime state are outside this comparison.
fn project_evidence(
    document: &module_engine_core::GraphDocument,
) -> Result<serde_json::Value, String> {
    let game = document
        .game
        .as_ref()
        .map(benchmark_game_hash)
        .transpose()?;
    let matched = BENCHMARK_REFERENCES
        .iter()
        .find(|r| Some(r.game) == game.as_deref());
    let reference = matched.unwrap_or(&BENCHMARK_REFERENCES[0]);
    let game_matches = matched.is_some();
    let custom_matches = benchmark_hash(&document.custom_sources)? == BENCHMARK_CONTROLLER;
    let accepted = serde_json::to_vec(document).map_err(|error| error.to_string())?;
    Ok(serde_json::json!({
        "project_id":null,
        "project_name":document.name,
        "project_identity_scope":"GraphDocument has no stable project UUID; name is display-only",
        "accepted_document_sha256":module_engine_project::hash_bytes(&accepted),
        "document_hash_scope":"serde JSON of accepted GraphDocument, before simulation",
        "reference_id":reference.name,
        "reference_sha256":reference.source,
        "authored_game_matches_reference":game_matches && custom_matches,
        "game_matches_reference":game_matches,
        "custom_sources_match_reference":custom_matches,
        "comparison_scope":"Complete authored GameProject and Custom source text. Graph, assets, compiled worker and runtime state are outside this comparison.",
        "whole_shipping_game_unmodified":null
    }))
}

#[cfg(test)]
mod project_evidence_tests {
    use super::*;

    #[test]
    fn published_identities_match_both_complete_references() {
        for (text, pin) in [benchmark_reference::PLANAR, benchmark_reference::RAPIER]
            .into_iter()
            .zip(&BENCHMARK_REFERENCES)
        {
            let doc: module_engine_core::GraphDocument = serde_json::from_str(text).unwrap();
            assert_eq!(
                module_engine_project::hash_bytes(text.as_bytes()),
                pin.source
            );
            assert_eq!(
                benchmark_game_hash(doc.game.as_ref().unwrap()).unwrap(),
                pin.game
            );
            assert_eq!(
                benchmark_hash(&doc.custom_sources).unwrap(),
                BENCHMARK_CONTROLLER
            );
            let evidence = project_evidence(&doc).unwrap();
            assert_eq!(evidence["reference_id"], pin.name);
            assert_eq!(evidence["reference_sha256"], pin.source);
            assert_eq!(evidence["authored_game_matches_reference"], true);
        }
    }

    #[test]
    fn signed_zero_and_missing_game_are_not_the_planar_workload() {
        let mut doc: module_engine_core::GraphDocument =
            serde_json::from_str(benchmark_reference::PLANAR).unwrap();
        let stock = doc.game.clone();
        let scene = doc.game.as_mut().unwrap().scenes.get_mut("arena").unwrap();
        let coordinate = scene
            .objects
            .iter_mut()
            .flat_map(|o| o.object.transform.translation.iter_mut())
            .find(|x| x.to_bits() == 0.0f32.to_bits())
            .unwrap();
        *coordinate = -0.0;
        assert_ne!(doc.game, stock);
        for game in [doc.game.take(), None] {
            doc.game = game;
            let evidence = project_evidence(&doc).unwrap();
            assert_eq!(evidence["reference_id"], "Two Arenas planar");
            assert_eq!(evidence["game_matches_reference"], false);
            assert_eq!(evidence["custom_sources_match_reference"], true);
            assert_eq!(evidence["authored_game_matches_reference"], false);
        }
    }

    #[test]
    fn pinned_reference_matches_current_stock_template() {
        let reference: module_engine_core::GraphDocument =
            serde_json::from_str(benchmark_reference::PLANAR).unwrap();
        let current = module_engine_two_arenas::document(reference.clone());
        assert_eq!(reference.game, current.game);
        assert_eq!(reference.custom_sources, current.custom_sources);
        let rapier: module_engine_core::GraphDocument =
            serde_json::from_str(benchmark_reference::RAPIER).unwrap();
        let current = module_engine_two_arenas::document_with_rapier(reference);
        assert_eq!(rapier.game, current.game);
        assert_eq!(rapier.custom_sources, current.custom_sources);
        assert_eq!(
            project_evidence(&rapier).unwrap()["authored_game_matches_reference"],
            true
        );
        let mut changed = rapier.clone();
        changed
            .custom_sources
            .insert("game-controller".into(), "changed".into());
        let evidence = project_evidence(&changed).unwrap();
        assert_eq!(evidence["game_matches_reference"], true);
        assert_eq!(evidence["custom_sources_match_reference"], false);
        assert_eq!(evidence["authored_game_matches_reference"], false);
    }

    #[test]
    fn stock_and_changed_authored_games_have_distinct_evidence() {
        let stock: module_engine_core::GraphDocument =
            serde_json::from_str(benchmark_reference::PLANAR).unwrap();
        let baseline = project_evidence(&stock).unwrap();
        assert_eq!(baseline["authored_game_matches_reference"], true);
        assert!(baseline["whole_shipping_game_unmodified"].is_null());
        let mut changed = stock.clone();
        let scene = changed
            .game
            .as_mut()
            .unwrap()
            .scenes
            .get_mut("arena")
            .unwrap();
        let count = scene.objects.len();
        let player = scene
            .objects
            .iter_mut()
            .find(|object| object.components.contains_key("health"))
            .unwrap();
        player.components.get_mut("health").unwrap()["current"] = serde_json::json!(5000);
        assert_eq!(scene.objects.len(), count);
        let other = project_evidence(&changed).unwrap();
        assert_eq!(other["authored_game_matches_reference"], false);
        assert_ne!(
            baseline["accepted_document_sha256"],
            other["accepted_document_sha256"]
        );
        let mut fifty = stock.clone();
        let scene = fifty
            .game
            .as_mut()
            .unwrap()
            .scenes
            .get_mut("arena")
            .unwrap();
        let enemy = scene
            .objects
            .iter()
            .find(|object| object.prefab.is_some())
            .unwrap()
            .clone();
        for index in 0..30 {
            let mut object = enemy.clone();
            object.object.id = 100_000 + index;
            scene.objects.push(object);
        }
        assert_eq!(
            project_evidence(&fifty).unwrap()["authored_game_matches_reference"],
            false
        );
        changed.game = None;
        assert_eq!(
            project_evidence(&changed).unwrap()["authored_game_matches_reference"],
            false
        );
        let mut script = stock.clone();
        script
            .custom_sources
            .insert("unknown".into(), "fn main() {}".into());
        assert_eq!(
            project_evidence(&script).unwrap()["authored_game_matches_reference"],
            false
        );
    }
}

struct NativeBenchmark {
    replay: Option<Arc<benchmark_replay::Replay>>,
    stand: Option<stand_control::Control>,
    own_window_ready: Box<dyn Fn() -> bool>,
    project_evidence: serde_json::Value,
    uncapped: bool,
    frame_profiling: bool,
    target_frames: usize,
    min_tick: u64,
    exit_start: Option<(Instant, std::time::SystemTime)>,
    folder: PathBuf,
    outcome: Arc<Mutex<Option<Result<(), String>>>>,
    physical_size: Box<dyn Fn() -> Option<[u32; 2]>>,
    monitor_size: Option<[u32; 2]>,
    refresh_millihertz: Option<u32>,
    started: Instant,
    waiting_started: Instant,
    arm_mode: BenchmarkArmMode,
    armed: bool,
    arm_wait_ms: Option<f64>,
    previous: Option<NativeFrameSample>,
    completed: usize,
    presented_tick_bounds: Option<(u64, u64)>,
    samples: Vec<NativeFrameSample>,
    model_paths: BTreeSet<String>,
    game_frames: Vec<Instant>,
    observed_game_frames: Vec<Instant>,
    captures: gpu_path_evidence::Captures,
    window_presents: WindowPresentations,
    frame_ages_ms: Vec<f64>,
    missing_completion_timestamps: usize,
    presentations: Vec<NativePresentationObservation>,
    seen_presentations: BTreeSet<(u64, u64, u64)>,
    last_presentation: Option<FramePresentation>,
    missing_frame_metadata: usize,
    invalid_presentation_metadata: usize,
    repeated_frame_identities: usize,
    invalid_completion_timestamps: usize,
    finished: bool,
    gui_graphics: GuiGraphicsInfo,
}

#[derive(Default)]
struct WindowPresentations {
    frames: Vec<WindowPresentSample>,
    worker_requests: usize,
    last_game_frame: Option<Weak<module_engine_core::Frame>>,
    path_evidence: gpu_path_evidence::Evidence,
}

#[derive(Serialize)]
struct WindowPresentSample {
    since_start_ms: f64,
    paint_through_present_ms: f64,
    present_cpu_ms: f64,
    pixels: [u32; 2],
    new_game_frame: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    queue_present_seq: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    payload_binding_id: Option<usize>,
}

impl WindowPresentations {
    fn from_environment() -> Self {
        let mut value = Self::default();
        value.path_evidence.enabled = std::env::var("MODULE_ENGINE_BENCH_GPU_EVIDENCE")
            .ok()
            .as_deref()
            == Some("1");
        value
    }
    fn record(
        &mut self,
        frame: module_engine_native_ui::WindowPresentation,
        game_frame: Option<&Arc<module_engine_core::Frame>>,
        started: Instant,
    ) {
        let Some(present) = frame.present_elapsed else {
            self.worker_requests += 1;
            return;
        };
        let new_game_frame = game_frame.is_some_and(|frame| {
            let current = Arc::downgrade(frame);
            if self
                .last_game_frame
                .as_ref()
                .is_some_and(|last| last.ptr_eq(&current))
            {
                return false;
            }
            self.last_game_frame = Some(current);
            true
        });
        self.frames.push(WindowPresentSample {
            queue_present_seq: self.path_evidence.enabled.then_some(self.frames.len() + 1),
            payload_binding_id: self.path_evidence.binding(game_frame),
            since_start_ms: frame.time.saturating_duration_since(started).as_secs_f64() * 1000.,
            paint_through_present_ms: frame.paint_elapsed.as_secs_f64() * 1000.,
            present_cpu_ms: present.as_secs_f64() * 1000.,
            pixels: frame.pixels,
            new_game_frame,
        });
    }

    fn report(&self) -> serde_json::Value {
        let summarize_intervals = |times: Vec<f64>| {
            timing_summary(times.windows(2).map(|pair| pair[1] - pair[0]).collect())
        };
        let times: Vec<_> = self
            .frames
            .iter()
            .filter(|frame| frame.new_game_frame)
            .map(|frame| frame.since_start_ms)
            .collect();
        let distinct: Vec<_> = times.windows(2).map(|pair| pair[1] - pair[0]).collect();
        let mut report = serde_json::json!({
            "new_frame_budgets": {
                "intervals": distinct.len(),
                "over_144fps_budget": distinct.iter().filter(|ms| **ms * 144.0 > 1000.0).count(),
                "over_60fps_budget": distinct.iter().filter(|ms| **ms * 60.0 > 1000.0).count(),
            },
            "scope": "CPU observations after successful root queue_present calls. Presentation CPU time includes pre_present_notify. Software worker requests are counted separately.",
            "queue_presented_frames": self.frames.len(),
            "software_present_worker_requests": self.worker_requests,
            "distinct_game_frames": times.len(),
            "queue_present_interval_ms": summarize_intervals(self.frames.iter().map(|frame| frame.since_start_ms).collect()),
            "distinct_game_frame_present_interval_ms": timing_summary(distinct),
            "paint_through_present_ms": timing_summary(self.frames.iter().map(|frame| frame.paint_through_present_ms).collect()),
            "present_cpu_ms": timing_summary(self.frames.iter().map(|frame| frame.present_cpu_ms).collect()),
            "samples": self.frames,
        });
        if self.path_evidence.enabled {
            report["gpu_path_evidence"] = self.path_evidence.report(
                &self
                    .frames
                    .iter()
                    .map(|s| s.payload_binding_id)
                    .collect::<Vec<_>>(),
            );
        }
        report
    }
}

#[derive(Serialize)]
struct NativePresentationObservation {
    metadata: FramePresentation,
    completed_since_start_ms: f64,
    observed_since_start_ms: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    timings: Option<Box<module_engine_core::FrameTimings>>,
}

#[cfg(test)]
mod gpu_evidence_contract_tests {
    use super::*;
    pub(super) fn present() -> module_engine_native_ui::WindowPresentation {
        module_engine_native_ui::WindowPresentation {
            time: Instant::now(),
            pixels: [64, 64],
            present_mode: "Immediate",
            paint_elapsed: Duration::ZERO,
            present_elapsed: Some(Duration::ZERO),
        }
    }
    #[test]
    fn legacy_report_omits_optional_evidence() {
        let mut window = WindowPresentations::default();
        window.record(present(), None, Instant::now());
        let report = window.report();
        assert!(report.get("gpu_path_evidence").is_none());
        assert!(report["samples"][0].get("queue_present_seq").is_none());
        assert!(report["samples"][0].get("payload_binding_id").is_none());
    }
    #[test]
    fn successful_queue_present_without_observed_binding_cannot_prove_gpu_path() {
        let mut window = WindowPresentations::default();
        window.path_evidence.enabled = true;
        window.record(present(), None, Instant::now());
        let report = window.report();
        assert_eq!(report["queue_presented_frames"], 1);
        assert_eq!(
            report["gpu_path_evidence"]["queue_present_unlinked_samples"],
            1
        );
        assert_eq!(
            report["gpu_path_evidence"]["observed_ui_gpu_path_verified"],
            false
        );
        assert_eq!(report["gpu_path_evidence"]["os_display_observed"], false);
    }
}

#[derive(Serialize)]
struct TimingSummary {
    samples: usize,
    mean_ms: f64,
    median_ms: f64,
    p95_ms: f64,
    max_ms: f64,
}
fn timing_summary(mut values: Vec<f64>) -> Option<TimingSummary> {
    if values.is_empty() {
        return None;
    }
    values.sort_by(f64::total_cmp);
    let samples = values.len();
    Some(TimingSummary {
        samples,
        mean_ms: values.iter().sum::<f64>() / samples as f64,
        median_ms: if samples.is_multiple_of(2) {
            (values[samples / 2 - 1] + values[samples / 2]) * 0.5
        } else {
            values[samples / 2]
        },
        p95_ms: values[((samples as f64 * 0.95).ceil() as usize).saturating_sub(1)],
        max_ms: values[samples - 1],
    })
}

impl NativeBenchmark {
    fn reached_target(&self) -> bool {
        self.samples.len() >= self.target_frames
            && self.game_frames.len() >= self.target_frames
            && (self.min_tick == 0
                || self
                    .samples
                    .last()
                    .is_some_and(|s| s.game_tick >= self.min_tick))
    }

    fn completion_reached(&self, snapshot: Option<&GameSnapshot>) -> bool {
        if let Some(control) = &self.stand {
            stand_control::covered(
                self.presented_tick_bounds.map(|p| p.0),
                self.presented_tick_bounds.map(|p| p.1),
                control.config.through_tick,
                snapshot.map_or(0, |s| s.state.tick),
            )
        } else {
            self.reached_target()
        }
    }
    fn arm(&mut self, now: Instant) -> bool {
        if self.arm_mode != BenchmarkArmMode::Manual || self.armed || self.finished {
            return false;
        }
        self.arm_wait_ms = Some(
            now.saturating_duration_since(self.waiting_started)
                .as_secs_f64()
                * 1000.,
        );
        self.started = now;
        self.armed = true;
        self.previous = None;
        self.completed = 0;
        self.presented_tick_bounds = None;
        self.samples.clear();
        self.game_frames.clear();
        self.observed_game_frames.clear();
        let evidence_enabled = self.window_presents.path_evidence.enabled;
        self.window_presents = WindowPresentations::default();
        self.window_presents.path_evidence.enabled = evidence_enabled;
        self.frame_ages_ms.clear();
        self.presentations.clear();
        self.seen_presentations.clear();
        self.last_presentation = None;
        self.missing_completion_timestamps = 0;
        self.missing_frame_metadata = 0;
        self.invalid_presentation_metadata = 0;
        self.repeated_frame_identities = 0;
        self.invalid_completion_timestamps = 0;
        true
    }
    fn observe_arm_key(&mut self, ui: &egui::Ui, now: Instant) -> bool {
        if self.arm_mode != BenchmarkArmMode::Manual || self.armed || self.finished {
            return false;
        }
        let pressed = ui.input_mut(|input| {
            if !input.focused {
                return false;
            }
            let fresh = input.events.iter().any(|event| {
                matches!(
                    event,
                    egui::Event::Key {
                        key: egui::Key::F9,
                        pressed: true,
                        repeat: false,
                        ..
                    }
                )
            });
            fresh && input.consume_key(egui::Modifiers::NONE, egui::Key::F9)
        });
        pressed && self.arm(now)
    }
    fn watchdog_reason(&self, now: Instant) -> Option<&'static str> {
        if let Some(control) = &self.stand {
            if self.samples.len() >= 200_000 || self.observed_game_frames.len() >= 200_000 {
                return Some("Stand observation capacity exceeded before coverage");
            }
            return control
                .watchdog(now)
                .then_some("Stand run watchdog before requested tick/frame coverage");
        }
        if !self.armed {
            (now.saturating_duration_since(self.waiting_started)
                .as_secs()
                >= 120)
                .then_some("120-second manual-arm watchdog: measurement was not armed with F9")
        } else {
            (now.saturating_duration_since(self.started).as_secs() >= 45).then_some(
                "45-second watchdog: window may be hidden, occluded, minimized, or too slow",
            )
        }
    }
    fn observe_game_frame(
        &mut self,
        now: Instant,
        completed_at: Option<Instant>,
        metadata: Option<&FramePresentation>,
        fresh: bool,
    ) {
        if !self.armed {
            return;
        }
        if self.arm_mode == BenchmarkArmMode::Manual
            && completed_at.is_some_and(|completed| completed < self.started)
        {
            return;
        }
        if fresh && self.completed >= BENCHMARK_WARMUP {
            self.observed_game_frames.push(now);
            let Some(completed) = completed_at else {
                self.missing_completion_timestamps += 1;
                return;
            };
            let Some(metadata) = metadata else {
                self.missing_frame_metadata += 1;
                return;
            };
            let provenance = &metadata.provenance;
            if !provenance.alpha.is_finite()
                || !(0. ..=1.).contains(&provenance.alpha)
                || !provenance.previous_time.is_finite()
                || !provenance.current_time.is_finite()
                || !provenance.visual_time.is_finite()
                || provenance.previous_tick > provenance.current_tick
                || provenance.previous_time > provenance.current_time
                || provenance.visual_time < provenance.previous_time - 1e-9
                || provenance.visual_time > provenance.current_time + 1e-9
            {
                self.invalid_presentation_metadata += 1;
                return;
            }
            let identity = (metadata.actor_id, metadata.epoch, metadata.serial);
            if self.seen_presentations.contains(&identity)
                || self.last_presentation.as_ref().is_some_and(|previous| {
                    previous.actor_id == metadata.actor_id && previous.serial >= metadata.serial
                })
            {
                self.repeated_frame_identities += 1;
                return;
            }
            if self.last_presentation.as_ref().is_some_and(|previous| {
                let old = &previous.provenance;
                previous.actor_id == metadata.actor_id
                    && previous.epoch == metadata.epoch
                    && previous.source_revision == metadata.source_revision
                    && previous.camera == metadata.camera
                    && old.generation == provenance.generation
                    && old.previous_tick == provenance.previous_tick
                    && old.current_tick == provenance.current_tick
                    && old.previous_time == provenance.previous_time
                    && old.current_time == provenance.current_time
                    && old.alpha == provenance.alpha
                    && old.visual_time == provenance.visual_time
            }) {
                // A new serial or origin label alone cannot turn the same
                // completed source sample into an interpolated presentation.
                self.invalid_presentation_metadata += 1;
                return;
            }
            if completed > now
                || self
                    .game_frames
                    .last()
                    .is_some_and(|previous| completed <= *previous)
            {
                self.invalid_completion_timestamps += 1;
                return;
            }
            self.seen_presentations.insert(identity);
            self.last_presentation = Some(metadata.clone());
            self.game_frames.push(completed);
            self.frame_ages_ms
                .push(now.duration_since(completed).as_secs_f64() * 1000.);
            self.presentations.push(NativePresentationObservation {
                metadata: metadata.clone(),
                completed_since_start_ms: completed
                    .saturating_duration_since(self.started)
                    .as_secs_f64()
                    * 1000.,
                observed_since_start_ms: now.saturating_duration_since(self.started).as_secs_f64()
                    * 1000.,
                timings: None,
            });
        }
    }
    fn record_ui_pass(
        &mut self,
        sample: Option<NativeFrameSample>,
        player_ui_ms: f64,
        hud_ms: f64,
    ) {
        if !self.armed {
            return;
        }
        if let Some(mut sample) = sample {
            sample.player_ui_ms = player_ui_ms;
            sample.hud_ms = hud_ms;
            self.previous = Some(sample);
        } else if let Some(previous) = &mut self.previous {
            previous.player_ui_ms += player_ui_ms;
            previous.hud_ms += hud_ms;
            previous.ui_calls += 1;
        }
    }
    fn complete_previous(&mut self, now: Instant, framework_cpu_seconds: Option<f32>) {
        if !self.armed {
            return;
        }
        if let Some(mut previous) = self.previous.take() {
            previous.callback_period_ms =
                now.duration_since(previous.started).as_secs_f64() * 1000.;
            previous.framework_cpu_ms = framework_cpu_seconds.map(|s| s as f64 * 1000.);
            if self.completed >= BENCHMARK_WARMUP {
                self.samples.push(previous);
            }
            self.completed += 1;
        }
    }

    fn finish(
        &mut self,
        snapshot: Option<&GameSnapshot>,
        error: Option<&str>,
        interrupted: Option<&str>,
    ) {
        if self.finished {
            return;
        }
        self.finished = true;
        let report_started = Instant::now();
        let callback = timing_summary(self.samples.iter().map(|s| s.callback_period_ms).collect());
        let framework = timing_summary(
            self.samples
                .iter()
                .filter_map(|s| s.framework_cpu_ms)
                .collect(),
        );
        let complete = self.armed && self.completion_reached(snapshot) && interrupted.is_none();
        let ui_fps = callback.as_ref().map(|s| 1000. / s.mean_ms);
        let game_frame_interval = timing_summary(
            self.game_frames
                .windows(2)
                .map(|v| v[1].duration_since(v[0]).as_secs_f64() * 1000.)
                .collect(),
        );
        let fps = game_frame_interval.as_ref().map(|s| 1000. / s.mean_ms);
        let observed_interval_ms = self
            .observed_game_frames
            .windows(2)
            .map(|frames| frames[1].duration_since(frames[0]).as_secs_f64() * 1000.)
            .collect::<Vec<_>>();
        let observed_interval = timing_summary(observed_interval_ms.clone());
        let physical_resolution_met = complete
            && self.samples.iter().all(|s| {
                s.framebuffer_pixels == Some([1920, 1080]) && s.canvas_pixels == [1920, 1080]
            });
        let workload_met = complete
            && self.samples.iter().all(|s| {
                s.reference_workload
                    && s.render_success
                    && !s.had_error
                    && s.window_visible != Some(false)
            });
        let ui_timing_met = callback
            .as_ref()
            .is_some_and(|s| s.mean_ms <= FRAME_BUDGET_MS && s.p95_ms <= FRAME_BUDGET_MS);
        let timing_met = ui_timing_met
            && game_frame_interval
                .as_ref()
                .is_some_and(|s| s.mean_ms <= FRAME_BUDGET_MS && s.p95_ms <= FRAME_BUDGET_MS);
        let timing_data_valid = self.missing_completion_timestamps == 0
            && self.missing_frame_metadata == 0
            && self.invalid_presentation_metadata == 0
            && self.repeated_frame_identities == 0
            && self.invalid_completion_timestamps == 0;
        let criterion_applicable = self.replay.is_none()
            && self.project_evidence["authored_game_matches_reference"] == true;
        let target_met = criterion_applicable
            && physical_resolution_met
            && workload_met
            && timing_met
            && error.is_none()
            && timing_data_valid;
        let diagnostics = snapshot.map(|snapshot| &snapshot.game_diagnostics);
        let benchmark_diagnostics = snapshot.map(crate::presentations::benchmark_diagnostics);
        let player_health = benchmark_diagnostics
            .as_ref()
            .and_then(|view| view.player_health);
        let mut report = serde_json::json!({
            "schema_version":5,
            "kind":"native-player-window",
            "project_evidence":self.project_evidence,
            "shipping_game_unmodified":null,
            "criterion_applicable":criterion_applicable,
            "criterion_status":if !criterion_applicable { "not_applicable" } else if target_met { "passed" } else { "failed" },
            "measurement_valid":complete && timing_data_valid && error.is_none() && self.samples.iter().all(|sample|sample.render_success && !sample.had_error),
            "input_mode":if self.replay.is_some() { "recorded fixed-tick gameplay input" } else { "normal Player input; authored gameplay values are reported by project_evidence" },
            "warmup_requested":BENCHMARK_WARMUP,"warmup_completed":self.completed.min(BENCHMARK_WARMUP),
            "measured_requested":self.target_frames,"measured_completed":self.samples.len(),"complete":complete,
            "completion_criterion":format!("At least {} UI callback samples and distinct completed Game frames after warmup; 45-second watchdog otherwise reports incomplete",self.target_frames),
            "target_fps":60,"budget_ms":FRAME_BUDGET_MS,"mean_fps":fps,"target_met":target_met,
            "ui_mean_fps":ui_fps,"unique_game_frame_interval":game_frame_interval,"unique_game_frames":self.game_frames.len(),"ui_timing_met":ui_timing_met,
            "legacy_mean_fps_scope":"Completion cadence of distinct worker frames observed by UI; retained for historical comparison, not display presentation cadence",
            "worker_completion_interval_of_observed_frames":game_frame_interval,
            "ui_observed_unique_frame_interval":observed_interval,
            "ui_observed_unique_mean_fps":observed_interval.as_ref().map(|summary|1000./summary.mean_ms),
            "observed_frame_age":timing_summary(self.frame_ages_ms.clone()),
            "missing_completion_timestamps":self.missing_completion_timestamps,"timing_data_valid":timing_data_valid,
            "missing_frame_metadata":self.missing_frame_metadata,
            "invalid_presentation_metadata":self.invalid_presentation_metadata,
            "repeated_frame_identities":self.repeated_frame_identities,
            "invalid_completion_timestamps":self.invalid_completion_timestamps,
            "presentation_samples":self.presentations,
            "presentation_origin_counts":{
                "CommittedState":self.presentations.iter().filter(|sample|matches!(sample.metadata.provenance.origin,module_engine_host::game_host::PresentationOrigin::CommittedState)).count(),
                "InterpolatedPose":self.presentations.iter().filter(|sample|matches!(sample.metadata.provenance.origin,module_engine_host::game_host::PresentationOrigin::InterpolatedPose)).count(),
                "Invalidated":self.presentations.iter().filter(|sample|matches!(sample.metadata.provenance.origin,module_engine_host::game_host::PresentationOrigin::Invalidated)).count()
            },
            "presentation_identity_scope":"Successful rendered simulation-state or genuine interpolated-pose samples; not pixel-distinct images. Actor/epoch/serial belong to the completed frame and survive retained last-good snapshots.",
            "timing_met":timing_met,"physical_resolution_met":physical_resolution_met,"shipping_twenty_enemy_load_met":workload_met,
            "callback_period":callback,"framework_cpu_through_tessellation_excluding_root_paint_and_present":framework
        });
        report.as_object_mut().unwrap().extend(serde_json::json!({
            "arming_mode":self.arm_mode.name(),"armed":self.armed,
            "arm_wait_ms":self.arm_wait_ms.unwrap_or_else(||self.waiting_started.elapsed().as_secs_f64()*1000.),
            "manual_arm_deadline_seconds":120,"measurement_watchdog_seconds":45,
        }).as_object().unwrap().clone());
        report.as_object_mut().unwrap().extend(serde_json::json!({
            "player_ui":timing_summary(self.samples.iter().map(|s|s.player_ui_ms).collect()),
            "player_ui_calls":self.samples.iter().map(|sample|sample.ui_calls).collect::<Vec<_>>(),
            "callback_period_samples_ms":self.samples.iter().map(|sample|sample.callback_period_ms).collect::<Vec<_>>(),
            "worker_completion_interval_samples_ms":self.game_frames.windows(2).map(|frames|frames[1].duration_since(frames[0]).as_secs_f64()*1000.).collect::<Vec<_>>(),
            "ui_observed_unique_frame_interval_samples_ms":observed_interval_ms,
            "observed_frame_age_samples_ms":self.frame_ages_ms,
            "game_step":timing_summary(self.samples.iter().map(|s|s.step_ms).collect()),
            "worker_cost_statistics_scope":"Last completed step/render cost observed at each UI callback; UI-weighted observations, not independent per-worker-frame samples",
            "input_dispatch":timing_summary(self.samples.iter().map(|s|s.dispatch_ms).collect()),
            "fresh_game_frame_callbacks":self.samples.iter().filter(|s|s.fresh_frame).count(),
            "presentation_transport":{
                "gpu_resident_fresh_frames":self.samples.iter().filter(|s|s.fresh_frame && s.gpu_resident).count(),
                "cpu_fresh_frames":self.samples.iter().filter(|s|s.fresh_frame && !s.gpu_resident).count(),
                "cpu_pixel_bytes_in_fresh_frames":self.samples.iter().filter(|s|s.fresh_frame).map(|s|s.cpu_frame_bytes).sum::<usize>(),
                "renderer_performance_first":self.samples.first().map(|s|s.renderer_performance),
                "renderer_performance_last":self.samples.last().map(|s|s.renderer_performance),
                "bridge_counters_last":self.samples.last().map(|s|s.gpu_bridge_counters),
                "gpu_only_measured":!self.samples.is_empty() && self.samples.iter().all(|s|s.gpu_resident && s.cpu_frame_bytes==0 && s.renderer_performance.cpu_readback_bytes==0),
                "scope":"Actual published payloads and renderer branch counters; explicit diagnostic captures remain separate. GPU copy/conversion is enqueued on the GUI device; worker completion is producer completion, not scanout."
            },
            "game_tick_first":self.samples.first().map(|s|s.game_tick),"game_tick_last":self.samples.last().map(|s|s.game_tick),
            "game_time_first":self.samples.first().map(|s|s.game_time),"game_time_last":self.samples.last().map(|s|s.game_time),
            "simulation_tick_samples":self.samples.iter().map(|s|s.game_tick).collect::<Vec<_>>(),
            "simulation_time_samples":self.samples.iter().map(|s|s.game_time).collect::<Vec<_>>(),
            "simulation_backlog_samples_seconds":self.samples.iter().map(|s|s.backlog_seconds).collect::<Vec<_>>(),
            "simulation_backlog_max_seconds":self.samples.iter().map(|s|s.backlog_seconds).reduce(f64::max),
            "deadline_wait_strategies":self.samples.iter().map(|sample|sample.deadline_wait_strategy).collect::<BTreeSet<_>>(),
            "deadline_wait_errors":self.samples.iter().filter_map(|sample|sample.deadline_wait_error.as_deref()).collect::<BTreeSet<_>>(),
            "deadline_wait_strategy_final":snapshot.map(|snapshot|snapshot.deadline_wait_strategy),
            "deadline_wait_error_final":snapshot.and_then(|snapshot|snapshot.deadline_wait_error.as_deref()),
            "simulation_progress":self.samples.first().zip(self.samples.last()).map(|(first,last)| {
                let wall=last.started.saturating_duration_since(first.started).as_secs_f64();
                serde_json::json!({"wall_seconds":wall,"ticks":last.game_tick.saturating_sub(first.game_tick),
                    "game_seconds":last.game_time-first.game_time,
                    "game_seconds_per_wall_second":(wall>0.).then(||(last.game_time-first.game_time)/wall),
                    "fixed_step_seconds":1./60.,"scope":"Authoritative simulation progression across measured UI observations, separate from interpolated presentation frequency"})
            }),
            "renderer_content_render_readback":timing_summary(self.samples.iter().map(|s|s.render_ms).collect()),
            "vulkan_content_render_readback":timing_summary(self.samples.iter().map(|s|s.render_ms).collect()),
            "rgba_conversion_and_egui_enqueue":timing_summary(self.samples.iter().map(|s|s.conversion_enqueue_ms).collect()),
            "hud_commands":timing_summary(self.samples.iter().map(|s|s.hud_ms).collect()),
            "framebuffer_pixels_first":self.samples.first().and_then(|s|s.framebuffer_pixels),
            "framebuffer_pixels_last":self.samples.last().and_then(|s|s.framebuffer_pixels),
            "canvas_pixels_first":self.samples.first().map(|s|s.canvas_pixels),
            "canvas_pixels_last":self.samples.last().map(|s|s.canvas_pixels),
            "offscreen_render_pixels":[1920,1080],"monitor_pixels":self.monitor_size,"monitor_refresh_millihertz":self.refresh_millihertz,
            "pixels_per_point":self.samples.last().map(|s|s.pixels_per_point),
            "gui_graphics":self.gui_graphics,
            "gl_vendor":self.gui_graphics.gl_vendor,"gl_renderer":self.gui_graphics.gl_renderer,"renderer_device":snapshot.map(|s|s.device.as_str()),"vulkan_device":snapshot.map(|s|s.device.as_str())
        }).as_object().unwrap().clone());
        let present_mode = benchmark_present_mode();
        let preset_output_valid = present_mode.effective_present_mode == Some("Immediate")
            && self
                .window_presents
                .frames
                .iter()
                .filter(|frame| frame.new_game_frame)
                .count()
                >= 2;
        let replay_valid = self.replay.as_ref().is_none_or(|track| {
            let (receipt, valid) = track.report(snapshot.map_or(0, |s| s.state.tick), self.started);
            report["input_replay"] = receipt;
            report["worker_steps"] =
                track.timing_report(self.started, snapshot.map_or(0, |s| s.state.tick));
            valid
        });
        if self.min_tick != 0 {
            report["minimum_replay_tick"] = serde_json::json!(self.min_tick);
            if let Some((monotonic, wall)) = self.exit_start {
                report["benchmark_exit"] = serde_json::json!({
                    "start_unix_ns": wall.duration_since(std::time::UNIX_EPOCH).ok()
                        .and_then(|t| u64::try_from(t.as_nanos()).ok()),
                    "to_report_start_ms": report_started.duration_since(monotonic).as_secs_f64()*1000.,
                });
            }
            report["completion_criterion"] = serde_json::json!(format!(
                "At least {} samples and new Game frames and observed tick {} or later. 45-second watchdog.",
                self.target_frames, self.min_tick
            ));
        }
        if let Some(trace) = snapshot.and_then(|snapshot| snapshot.service_poll_trace.as_ref()) {
            report["worker_service_polls"] = serde_json::json!({
                "scope":"poll_services_wall_time_including_idle_checks",
                "is_full_worker_cpu":false,
                "final_game_tick":snapshot.map(|snapshot|snapshot.state.tick),
                "trace":trace,
            });
        }
        if let Some(control) = &self.stand {
            report["stand_control"] = control.report();
            report["stand_control"]["completed_window_tick_bounds"] =
                serde_json::json!(self.presented_tick_bounds);
            report["completion_criterion"] = serde_json::json!(format!(
                "Completed window submission at/before 60 and at/after {}; committed prefix through that successor; bounded stand watchdog",
                control.config.through_tick + 15
            ));
        }
        if self.captures.active() {
            report["diagnostic_captures"] = self.captures.report();
        }
        let measurement_valid = report["measurement_valid"] == true
            && !self.captures.active()
            && (!self.uncapped || preset_output_valid)
            && replay_valid;
        report["measurement_valid"] = serde_json::json!(measurement_valid);
        report["target_met"] = serde_json::json!(target_met && measurement_valid);
        report["criterion_status"] = serde_json::json!(if !measurement_valid {
            "invalid_measurement"
        } else if !criterion_applicable {
            "not_applicable"
        } else if target_met {
            "passed"
        } else {
            "failed"
        });
        report.as_object_mut().unwrap().extend(serde_json::json!({
            "cpu_identifier":std::env::var("PROCESSOR_IDENTIFIER").ok(),
            "effective_present_mode":present_mode.effective_present_mode,
            "effective_present_mode_unavailable_reason":present_mode.effective_present_mode_unavailable_reason,
            "observed_present_modes":present_mode.observed_present_modes,
            "window_swapchain":self.window_presents.report(),
            "frame_profiling":self.frame_profiling,
            "preset_output_valid":self.uncapped.then_some(preset_output_valid),
            "presentation_pacing": if self.uncapped { "uncapped" } else { "scheduled" },
            "native_vsync_requested":!self.uncapped && gui_vsync_requested().unwrap_or(true),"model_paths":self.model_paths,"world_kind":snapshot.map(|s|format!("{:?}",s.world_kind)),
            "enemy_count_min":self.samples.iter().map(|s|s.enemies).min(),"enemy_count_max":self.samples.iter().map(|s|s.enemies).max(),
            "game_status_final":benchmark_diagnostics.as_ref().and_then(|view| view.status),"player_health_final":player_health,
            "game_diagnostics_final":diagnostics,
            "game_status_samples":self.samples.iter().map(|s|s.game_status.as_str()).collect::<Vec<_>>(),
            "render_success_samples":self.samples.iter().map(|s|s.render_success).collect::<Vec<_>>(),
            "error_samples":self.samples.iter().map(|s|s.had_error).collect::<Vec<_>>(),
            "window_visible_samples":self.samples.iter().map(|s|s.window_visible).collect::<Vec<_>>(),
            "user_input_samples":self.samples.iter().map(|s|s.user_input).collect::<Vec<_>>(),
            "focused_frames":self.samples.iter().filter(|s|s.focused).count(),"user_input_frames":self.samples.iter().filter(|s|s.user_input).count(),
            "error_frames":self.samples.iter().filter(|s|s.had_error).count(),"last_error":error,"interrupted":interrupted,
            "measurement_scope":"Callback cadence is UI callback start-to-start, including intervening texture upload, draw, swap/vsync and OS scheduling. Player UI/HUD costs aggregate all egui passes. Legacy mean_fps/unique_game_frame_interval use worker completion timestamps of distinct frames observed by UI; worker frames skipped between UI callbacks are not independently counted. UI-observed unique-frame intervals use callback observation times, and age is observation minus worker completion. These separate series do not measure physical presentation, scanout or GPU timestamps. Simulation and selected-renderer costs are last-completed UI-weighted observations; legacy vulkan-named fields alias those renderer measurements."
        }).as_object().unwrap().clone());
        report["service_diagnostics_final"] =
            snapshot.map_or(serde_json::Value::Null, |snapshot| {
                let mut fields = snapshot.service_diagnostics.clone();
                snapshot.service_history.include_in(&mut fields);
                fields
            });
        let result = serde_json::to_vec_pretty(&report)
            .map_err(|e| e.to_string())
            .and_then(|bytes| {
                std::fs::write(self.folder.join("native-frame-report.json"), bytes)
                    .map_err(|e| e.to_string())
            })
            .and_then(|()| {
                if !replay_valid {
                    Err("Missing benchmark replay observations".into())
                } else if self.uncapped && !preset_output_valid {
                    Err("Preset benchmark requires Immediate and at least two distinct game frames presented to the window".into())
                } else if complete {
                    Ok(())
                } else {
                    Err(interrupted
                        .unwrap_or("Native Player benchmark incomplete")
                        .to_owned())
                }
            });
        if let Ok(mut outcome) = self.outcome.lock() {
            *outcome = Some(result);
        }
    }
}
pub fn update_texture(
    ui: &egui::Ui,
    texture: &mut Option<egui::TextureHandle>,
    frame: &module_engine_core::Frame,
) {
    debug_assert!(frame.gpu.is_none() && frame.is_valid());
    let image = egui::ColorImage::from_rgba_unmultiplied([frame.width, frame.height], &frame.rgba);
    if let Some(texture) = texture {
        texture.set(image, egui::TextureOptions::LINEAR);
    } else {
        *texture = Some(
            ui.ctx()
                .load_texture("game-frame", image, egui::TextureOptions::LINEAR),
        );
    }
}

/// Returns true only when this frame's GPU copy or CPU upload was enqueued.
/// Backpressure retains the previous display without inventing fresh frames.
pub fn update_presented_texture(
    ui: &egui::Ui,
    texture: &mut Option<egui::TextureHandle>,
    gpu_texture: &mut GpuTexture,
    bridge: Option<&GpuPresentationBridge>,
    frame: &module_engine_core::Frame,
) -> Result<bool, String> {
    if !frame.is_valid() {
        return Err("Renderer returned an incomplete CPU/GPU frame".into());
    }
    if frame.gpu.is_some() {
        let bridge = bridge.ok_or("GPU frame has no compatible native presentation endpoint")?;
        if gpu_texture.update(bridge, frame)?.is_some() {
            *texture = None;
            Ok(true)
        } else {
            Ok(false)
        }
    } else {
        update_texture(ui, texture, frame);
        Ok(true)
    }
}

pub fn presentation_texture_id(
    texture: &Option<egui::TextureHandle>,
    gpu_texture: &GpuTexture,
) -> Option<egui::TextureId> {
    texture
        .as_ref()
        .map(egui::TextureHandle::id)
        .or_else(|| gpu_texture.texture_id())
}

pub fn configure_style(ctx: &egui::Context) {
    let mut style = (*ctx.style_of(egui::Theme::Dark)).clone();
    style.visuals = egui::Visuals::dark();
    style.visuals.panel_fill = Color32::from_rgb(23, 29, 42);
    style.visuals.window_fill = Color32::from_rgb(28, 35, 49);
    style.visuals.selection.bg_fill = Color32::from_rgb(38, 113, 112);
    style.visuals.widgets.active.bg_fill = Color32::from_rgb(35, 125, 116);
    style.spacing.item_spacing = Vec2::new(8.0, 7.0);
    style.spacing.button_padding = Vec2::new(10.0, 6.0);
    ctx.set_style_of(egui::Theme::Dark, style);
    ctx.set_theme(egui::ThemePreference::Dark);
}

#[cfg(test)]
mod native_options_tests {
    use super::*;

    fn options(platform: GuiPlatform) -> eframe::NativeOptions {
        let policy = gui_policy_for(platform, None, None, false).unwrap();
        native_options_for(egui::ViewportBuilder::default(), policy)
    }

    fn backends(options: eframe::NativeOptions) -> eframe::wgpu::Backends {
        assert_eq!(options.renderer, eframe::Renderer::Wgpu);
        let eframe::egui_wgpu::WgpuSetup::CreateNew(setup) = options.wgpu_options.wgpu_setup else {
            panic!("Native GUI must create its own independent wgpu setup");
        };
        setup.instance_descriptor.backends
    }

    #[test]
    fn windows_policy_keeps_dx12_and_linux_policy_uses_only_vulkan() {
        // These are pure cross-platform policy checks, not Linux execution.
        assert_eq!(
            backends(options(GuiPlatform::Windows)),
            eframe::wgpu::Backends::DX12
        );
        assert_eq!(
            backends(options(GuiPlatform::Linux)),
            eframe::wgpu::Backends::VULKAN
        );
    }

    #[test]
    fn legacy_capture_cannot_silently_change_the_default_backend() {
        for platform in [GuiPlatform::Windows, GuiPlatform::Linux] {
            for renderer in [None, Some("wgpu")] {
                let error = gui_policy_for(platform, renderer, None, true).unwrap_err();
                assert!(error.contains("EFRAME_SCREENSHOT_TO"));
                assert!(error.contains("MODULE_ENGINE_UI_SCREENSHOT_TO"));
            }
            let policy = gui_policy_for(platform, Some("glow"), None, true).unwrap();
            assert_eq!(policy.renderer, eframe::Renderer::Glow);
            assert_eq!(policy.gpu_backend(), "OpenGL");
        }
    }

    #[test]
    fn window_system_selection_is_independent_of_the_gpu_policy() {
        for (name, window_system) in [
            ("auto", WindowSystem::Auto),
            ("wayland", WindowSystem::Wayland),
            ("x11", WindowSystem::X11),
        ] {
            let policy = gui_policy_for(GuiPlatform::Linux, None, Some(name), false).unwrap();
            assert_eq!(policy.window_system, window_system);
            assert_eq!(policy.renderer, eframe::Renderer::Wgpu);
            assert_eq!(policy.gpu_backend(), "Vulkan");
            let glow = gui_policy_for(GuiPlatform::Linux, Some("glow"), Some(name), false).unwrap();
            assert_eq!(glow.window_system, window_system);
            assert_eq!(glow.gpu_backend(), "OpenGL");
        }
        assert!(gui_policy_for(GuiPlatform::Windows, None, Some("wayland"), false).is_err());
        assert!(gui_policy_for(GuiPlatform::Other, None, Some("x11"), false).is_err());
    }

    #[test]
    fn missing_linux_display_is_rejected_before_gpu_startup() {
        assert!(validate_linux_display(WindowSystem::Auto, false, false).is_err());
        let error = validate_linux_display(WindowSystem::Wayland, false, true).unwrap_err();
        assert!(error.contains("window-system=wayland"));
        assert!(error.contains("WAYLAND_DISPLAY"));
        assert!(validate_linux_display(WindowSystem::X11, true, false).is_err());
        assert!(validate_linux_display(WindowSystem::Auto, true, false).is_ok());
        assert!(validate_linux_display(WindowSystem::Auto, false, true).is_ok());
        assert!(validate_linux_display(WindowSystem::Wayland, true, false).is_ok());
        assert!(validate_linux_display(WindowSystem::X11, false, true).is_ok());
    }

    #[test]
    fn invalid_renderer_and_window_system_values_are_not_ignored() {
        for renderer in ["invalid", "", "dx12", "vulkan"] {
            assert!(gui_policy_for(GuiPlatform::Windows, Some(renderer), None, false).is_err());
        }
        for window_system in ["invalid", "", "dx12", "vulkan"] {
            assert!(gui_policy_for(GuiPlatform::Linux, None, Some(window_system), false).is_err());
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn native_linux_options_install_the_winit_window_system_hook() {
        for requested in ["auto", "wayland", "x11"] {
            let policy = gui_policy_for(GuiPlatform::Linux, None, Some(requested), false).unwrap();
            let options = native_options_for(egui::ViewportBuilder::default(), policy);
            assert!(options.event_loop_builder.is_some());
            assert_eq!(backends(options), eframe::wgpu::Backends::VULKAN);
        }
    }
}

#[cfg(all(test, windows))]
mod startup_tests {
    use super::prepare_on_host_thread;
    use std::{ffi::c_void, sync::Arc, sync::Mutex, thread};

    #[link(name = "ole32")]
    unsafe extern "system" {
        fn CoInitializeEx(reserved: *const c_void, flags: u32) -> i32;
        fn CoUninitialize();
        fn OleInitialize(reserved: *const c_void) -> i32;
        fn OleUninitialize();
    }

    struct Apartment(bool);
    impl Drop for Apartment {
        fn drop(&mut self) {
            if self.0 {
                unsafe { OleUninitialize() };
            } else {
                unsafe { CoUninitialize() };
            }
        }
    }

    #[test]
    fn host_preparation_keeps_mta_discovery_off_the_sta_window_thread() {
        // Cargo's test runner may already use COM. Use a fresh GUI stand-in so
        // the test measures this startup boundary rather than its environment.
        thread::spawn(|| {
            let gui_thread = thread::current().id();
            let prepared_thread = prepare_on_host_thread(|| {
                let host_thread = thread::current().id();
                assert_ne!(host_thread, gui_thread);
                // This is the same MTA initialization requested by the locked
                // find-msvc-tools discovery path before the native window.
                let initialized = unsafe { CoInitializeEx(std::ptr::null(), 0) };
                assert!(initialized >= 0, "MTA initialization: {initialized:#x}");
                let _apartment = Apartment(false);
                Ok(host_thread)
            })
            .unwrap();
            assert_ne!(prepared_thread, gui_thread);
            let initialized = unsafe { OleInitialize(std::ptr::null()) };
            assert!(initialized >= 0, "STA/OLE initialization: {initialized:#x}");
            let _apartment = Apartment(true);
        })
        .join()
        .unwrap();
    }

    #[test]
    fn host_preparation_joins_failures_and_releases_owned_resources() {
        struct Owned(Arc<Mutex<Vec<thread::ThreadId>>>);
        impl Drop for Owned {
            fn drop(&mut self) {
                self.0.lock().unwrap().push(thread::current().id());
            }
        }

        let caller = thread::current().id();
        let released = Arc::new(Mutex::new(vec![]));
        let result: Result<(), String> = prepare_on_host_thread(|| {
            let _owned = Owned(released.clone());
            Err("original host error".into())
        });
        assert_eq!(result.unwrap_err(), "original host error");
        let result: Result<(), String> = prepare_on_host_thread(|| {
            let _owned = Owned(released.clone());
            panic!("host startup panic fixture");
        });
        assert_eq!(result.unwrap_err(), "Player host preparation panicked");
        let released = released.lock().unwrap();
        assert_eq!(released.len(), 2);
        assert!(released.iter().all(|thread| *thread != caller));
    }
}

#[cfg(test)]
mod timing_tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn terminal_benchmark_keeps_save_choices_without_a_close_loop() {
        let ctx = egui::Context::default();
        let mut player =
            Player::new_with_target(neutral_test_host(), &ctx, Some(benchmark()), None);
        player.save_mode = SaveCloseMode::Background;
        player.save_close = Some(77);
        for (ready, finished) in [(false, false), (true, false), (false, true)] {
            player.benchmark_ready_to_finish = ready;
            player.benchmark.as_mut().unwrap().finished = finished;
            for frame in 0..3 {
                let output = ctx.run_ui(Default::default(), |ui| player.save_ui(ui.ctx()));
                if frame == 2 {
                    let visible = |label: &str| {
                        output.shapes.iter().any(|shape| {
                            matches!(&shape.shape, egui::Shape::Text(t) if t.galley.text() == label)
                        })
                    };
                    assert_eq!(visible("Return to game"), !(ready || finished));
                    assert_eq!(visible("The benchmark has ended."), ready || finished);
                    assert!(visible("Retry save") && visible("Exit without confirmed progress"));
                    assert!(!player.save_close_permitted);
                }
                output.drop_without_applying_deltas();
            }
        }
        player.worker.shutdown();
    }

    #[test]
    fn terminal_benchmark_reports_missing_save_confirmation_after_collecting_frames() {
        let ctx = egui::Context::default();
        let mut run = benchmark();
        run.folder = std::env::temp_dir().join(format!(
            "module-engine-save-exit-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir(&run.folder).unwrap();
        let file = run.folder.join("native-frame-report.json");
        run.target_frames = 1;
        run.samples.push(sample(run.started));
        run.game_frames.push(run.started);
        assert!(run.completion_reached(None));
        let outcome = run.outcome.clone();
        let mut player = Player::new_with_target(neutral_test_host(), &ctx, Some(run), None);
        player.save_mode = SaveCloseMode::Background;
        player.benchmark_ready_to_finish = true;
        player.save_close = Some(77);
        player.save_close_permitted = true;
        player.shutdown();

        let report: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
        std::fs::remove_file(&file).unwrap();
        std::fs::remove_dir(file.parent().unwrap()).unwrap();
        assert_eq!(report["measured_completed"], 1);
        assert_eq!(report["unique_game_frames"], 1);
        assert_eq!(report["complete"], false);
        assert_eq!(report["measurement_valid"], false);
        let reason = "Native Player closed before save confirmation";
        assert_eq!(report["interrupted"], reason);
        assert_eq!(*outcome.lock().unwrap(), Some(Err(reason.to_owned())));
    }

    #[test]
    fn close_dialog_and_its_return_frame_are_outside_game_present_samples() {
        use super::gpu_evidence_contract_tests::present;
        use module_engine_native_ui::NativeApp;
        let ctx = egui::Context::default();
        let mut player =
            Player::new_with_target(neutral_test_host(), &ctx, Some(benchmark()), None);
        player.save_mode = SaveCloseMode::Background;
        let count = |player: &Player| {
            player
                .benchmark
                .as_ref()
                .unwrap()
                .window_presents
                .frames
                .len()
        };
        player.frame_presented(present());
        assert_eq!(count(&player), 1);
        let mut output = ctx.run_ui(Default::default(), |ui| {
            player.request_close(ui.ctx());
            player.save_ui(ui.ctx());
        });
        output.textures_delta.clear();
        player.frame_presented(present());
        assert_eq!(count(&player), 1);
        // Return clears the request inside the dialog before the shell presents it.
        player.save_close = None;
        player.frame_presented(present());
        assert_eq!(count(&player), 1);
        let mut output = ctx.run_ui(Default::default(), |ui| player.save_ui(ui.ctx()));
        output.textures_delta.clear();
        player.frame_presented(present());
        assert_eq!(count(&player), 2);
        player.worker.shutdown();
    }

    #[test]
    fn recorded_minimum_tick_preserves_both_original_frame_requirements() {
        assert_eq!(benchmark_min_tick(None, false).unwrap(), 0);
        assert!(benchmark_min_tick(Some("315"), false).is_err());
        assert!(benchmark_min_tick(Some("2401"), true).is_err());
        let mut b = benchmark();
        b.target_frames = 1;
        b.min_tick = benchmark_min_tick(Some("315"), true).unwrap();
        let mut s = sample(b.started);
        s.game_tick = 315;
        b.samples.push(s);
        assert!(!b.completion_reached(None));
        b.game_frames.push(b.started);
        assert!(b.completion_reached(None));
        b.samples[0].game_tick = 293;
        assert!(!b.completion_reached(None));
        b.min_tick = 0;
        assert!(b.completion_reached(None));
    }

    #[test]
    fn longer_interactive_benchmark_is_explicit_and_bounded() {
        assert_eq!(benchmark_frame_count(None).unwrap(), 120);
        assert_eq!(benchmark_frame_count(Some("1800")).unwrap(), 1800);
        for value in ["0", "119", "2401", "-1", "NaN", "", "12.0"] {
            assert!(benchmark_frame_count(Some(value)).is_err());
        }
    }

    fn benchmark() -> NativeBenchmark {
        NativeBenchmark {
            replay: None,
            stand: None,
            own_window_ready: Box::new(|| true),
            project_evidence: serde_json::Value::Null,
            target_frames: BENCHMARK_FRAMES,
            min_tick: 0,
            exit_start: None,
            uncapped: false,
            frame_profiling: false,
            folder: PathBuf::new(),
            outcome: Arc::new(Mutex::new(None)),
            physical_size: Box::new(|| Some([1920, 1080])),
            monitor_size: None,
            refresh_millihertz: None,
            started: Instant::now(),
            waiting_started: Instant::now(),
            arm_mode: BenchmarkArmMode::Automatic,
            armed: true,
            arm_wait_ms: Some(0.),
            previous: None,
            completed: BENCHMARK_WARMUP,
            presented_tick_bounds: None,
            samples: vec![],
            model_paths: BTreeSet::new(),
            game_frames: vec![],
            observed_game_frames: vec![],
            captures: Default::default(),
            window_presents: WindowPresentations::default(),
            frame_ages_ms: vec![],
            missing_completion_timestamps: 0,
            presentations: vec![],
            seen_presentations: BTreeSet::new(),
            last_presentation: None,
            missing_frame_metadata: 0,
            invalid_presentation_metadata: 0,
            repeated_frame_identities: 0,
            invalid_completion_timestamps: 0,
            finished: false,
            gui_graphics: GuiGraphicsInfo::default(),
        }
    }

    fn sample(started: Instant) -> NativeFrameSample {
        NativeFrameSample {
            started,
            callback_period_ms: 0.,
            framework_cpu_ms: None,
            player_ui_ms: 0.,
            ui_calls: 1,
            step_ms: 2.,
            render_ms: 3.,
            dispatch_ms: 0.01,
            fresh_frame: true,
            gpu_resident: false,
            cpu_frame_bytes: 1920 * 1080 * 4,
            renderer_performance: Default::default(),
            gpu_bridge_counters: Default::default(),
            game_tick: 60,
            game_time: 1.,
            backlog_seconds: 0.,
            deadline_wait_strategy: "test",
            deadline_wait_error: None,
            conversion_enqueue_ms: 0.5,
            hud_ms: 0.,
            framebuffer_pixels: Some([1920, 1080]),
            canvas_pixels: [1920, 1080],
            pixels_per_point: 1.,
            enemies: 20,
            game_status: "Playing".into(),
            reference_workload: true,
            render_success: true,
            focused: true,
            window_visible: Some(true),
            user_input: false,
            had_error: false,
        }
    }

    #[test]
    fn benchmark_arm_configuration_is_explicit_and_default_stays_automatic() {
        assert_eq!(
            benchmark_arm_mode(None).unwrap(),
            BenchmarkArmMode::Automatic
        );
        assert_eq!(
            benchmark_arm_mode(Some("automatic")).unwrap(),
            BenchmarkArmMode::Automatic
        );
        assert_eq!(
            benchmark_arm_mode(Some("manual")).unwrap(),
            BenchmarkArmMode::Manual
        );
        for value in ["", "auto", "Manual", " manual ", "true"] {
            assert!(benchmark_arm_mode(Some(value)).is_err());
        }
    }

    #[test]
    fn manual_benchmark_consumes_one_fresh_f9_ui_edge_and_ignores_repeat() {
        let mut benchmark = benchmark();
        benchmark.arm_mode = BenchmarkArmMode::Manual;
        benchmark.armed = false;
        let context = egui::Context::default();
        let now = Instant::now();
        benchmark.waiting_started = now;
        // egui derives repeat from held keys. Establish the physical held
        // state without observing the initial edge, then repeat, release,
        // and press afresh through the real input normalizer.
        let mut output = context.run_ui(
            egui::RawInput {
                focused: true,
                events: vec![egui::Event::Key {
                    key: egui::Key::F9,
                    physical_key: Some(egui::Key::F9),
                    pressed: true,
                    repeat: false,
                    modifiers: egui::Modifiers::NONE,
                }],
                ..Default::default()
            },
            |_| {},
        );
        output.textures_delta.clear();
        for (pressed, repeat) in [(true, true), (false, false), (true, false), (true, true)] {
            let was_armed = benchmark.armed;
            let mut armed = false;
            let mut output = context.run_ui(
                egui::RawInput {
                    focused: true,
                    events: vec![egui::Event::Key {
                        key: egui::Key::F9,
                        physical_key: Some(egui::Key::F9),
                        pressed,
                        repeat,
                        modifiers: egui::Modifiers::NONE,
                    }],
                    ..Default::default()
                },
                |ui| {
                    armed |= benchmark.observe_arm_key(ui, now + Duration::from_secs(2));
                },
            );
            output.textures_delta.clear();
            assert_eq!(armed, pressed && !repeat && !was_armed);
        }
        assert!(benchmark.armed);
        assert_eq!(benchmark.arm_wait_ms, Some(2000.));
        assert_eq!(benchmark.completed, 0);
    }

    #[test]
    fn unarmed_collectors_do_not_advance_and_arming_resets_all_measured_identity_and_time_state() {
        let mut benchmark = benchmark();
        benchmark.arm_mode = BenchmarkArmMode::Manual;
        benchmark.armed = false;
        let old = Instant::now();
        benchmark.waiting_started = old;
        benchmark.previous = Some(sample(old));
        benchmark.record_ui_pass(Some(sample(old + Duration::from_millis(1))), 9., 4.);
        benchmark.complete_previous(old + Duration::from_millis(20), Some(0.001));
        benchmark.observe_game_frame(
            old + Duration::from_millis(20),
            Some(old),
            Some(&presentation(1)),
            true,
        );
        assert_eq!(benchmark.completed, BENCHMARK_WARMUP);
        assert_eq!(benchmark.previous.as_ref().unwrap().started, old);
        assert!(
            benchmark.samples.is_empty()
                && benchmark.game_frames.is_empty()
                && benchmark.observed_game_frames.is_empty()
        );
        benchmark.samples.push(sample(old));
        benchmark.game_frames.push(old);
        benchmark.observed_game_frames.push(old);
        benchmark.frame_ages_ms.push(3.);
        benchmark.presentations.push(NativePresentationObservation {
            metadata: presentation(1),
            completed_since_start_ms: 1.,
            observed_since_start_ms: 2.,
            timings: None,
        });
        benchmark.seen_presentations.insert((1, 1, 1));
        benchmark.last_presentation = Some(presentation(1));
        benchmark.missing_completion_timestamps = 1;
        benchmark.missing_frame_metadata = 2;
        benchmark.invalid_presentation_metadata = 3;
        benchmark.repeated_frame_identities = 4;
        benchmark.invalid_completion_timestamps = 5;
        let armed_at = old + Duration::from_secs(3);
        assert!(benchmark.arm(armed_at));
        assert_eq!(benchmark.started, armed_at);
        assert_eq!(benchmark.completed, 0);
        assert!(benchmark.previous.is_none());
        assert!(
            benchmark.samples.is_empty()
                && benchmark.game_frames.is_empty()
                && benchmark.observed_game_frames.is_empty()
                && benchmark.frame_ages_ms.is_empty()
                && benchmark.presentations.is_empty()
                && benchmark.seen_presentations.is_empty()
                && benchmark.last_presentation.is_none()
        );
        assert_eq!(
            [
                benchmark.missing_completion_timestamps,
                benchmark.missing_frame_metadata,
                benchmark.invalid_presentation_metadata,
                benchmark.repeated_frame_identities,
                benchmark.invalid_completion_timestamps
            ],
            [0; 5]
        );
        benchmark.completed = BENCHMARK_WARMUP;
        benchmark.observe_game_frame(
            armed_at + Duration::from_millis(5),
            Some(old),
            Some(&presentation(1)),
            true,
        );
        assert!(
            benchmark.game_frames.is_empty() && benchmark.observed_game_frames.is_empty(),
            "A pre-arm completion cannot enter the measured series"
        );
        benchmark.observe_game_frame(
            armed_at + Duration::from_millis(6),
            Some(armed_at + Duration::from_millis(1)),
            Some(&presentation(1)),
            true,
        );
        assert_eq!(benchmark.game_frames.len(), 1);
        assert!(!benchmark.arm(armed_at + Duration::from_secs(1)));
        assert_eq!(benchmark.game_frames.len(), 1);
    }

    #[test]
    fn manual_wait_deadline_and_measured_watchdog_have_separate_origins_and_timeout_is_incomplete()
    {
        let mut benchmark = benchmark();
        benchmark.arm_mode = BenchmarkArmMode::Manual;
        benchmark.armed = false;
        benchmark.completed = 0;
        let now = Instant::now();
        benchmark.started = now;
        benchmark.waiting_started = now;
        assert!(
            benchmark
                .watchdog_reason(now + Duration::from_secs(119))
                .is_none()
        );
        let reason = benchmark
            .watchdog_reason(now + Duration::from_secs(120))
            .unwrap();
        assert!(reason.starts_with("120-second"));
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../work/verification/g1-20261027/player-arm-tests")
            .join(format!(
                "{}-{}",
                std::process::id(),
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap()
                    .as_nanos()
            ));
        std::fs::create_dir_all(&root).unwrap();
        benchmark.folder = root.clone();
        benchmark.finish(None, None, Some(reason));
        let report: serde_json::Value =
            serde_json::from_slice(&std::fs::read(root.join("native-frame-report.json")).unwrap())
                .unwrap();
        assert_eq!(report["arming_mode"], "manual");
        assert_eq!(report["armed"], false);
        assert_eq!(report["complete"], false);
        assert_eq!(report["measured_completed"], 0);
        assert_eq!(report["warmup_completed"], 0);
        assert_eq!(report["target_met"], false);
        assert!(report.get("input_replay").is_none());
        assert!(benchmark.outcome.lock().unwrap().as_ref().unwrap().is_err());
        assert!(!benchmark.arm(now));
        // A failed recording should still identify the actual source of game input.
        let mut recorded = super::timing_tests::benchmark();
        recorded.uncapped = true;
        recorded.folder = root.join("replay");
        std::fs::create_dir_all(&recorded.folder).unwrap();
        let track = recorded.folder.join("track.json");
        std::fs::write(
            &track,
            br#"{"version":1,"entity":1,"segments":[{"ticks":5}]}"#,
        )
        .unwrap();
        recorded.replay = Some(Arc::new(
            benchmark_replay::Replay::read(track.to_str().unwrap()).unwrap(),
        ));
        recorded.finish(None, None, Some(reason));
        let report: serde_json::Value = serde_json::from_slice(
            &std::fs::read(recorded.folder.join("native-frame-report.json")).unwrap(),
        )
        .unwrap();
        assert_eq!(report["input_mode"], "recorded fixed-tick gameplay input");
        assert_eq!(report["input_replay"]["complete_prefix"], false);
        assert_eq!(report["measurement_valid"], false);
        assert_eq!(report["criterion_applicable"], false);
        let mut active = super::timing_tests::benchmark();
        active.arm_mode = BenchmarkArmMode::Manual;
        active.armed = false;
        active.waiting_started = now;
        let armed_at = now + Duration::from_secs(110);
        assert!(active.arm(armed_at));
        assert!(
            active
                .watchdog_reason(armed_at + Duration::from_secs(44))
                .is_none()
        );
        assert!(
            active
                .watchdog_reason(armed_at + Duration::from_secs(45))
                .unwrap()
                .starts_with("45-second")
        );
        active.folder = root.join("armed");
        std::fs::create_dir_all(&active.folder).unwrap();
        let mut failed = sample(armed_at + Duration::from_millis(20));
        failed.render_success = false;
        failed.had_error = true;
        failed.window_visible = None;
        active.samples = vec![sample(armed_at), failed];
        let mut worker = GameWorker::spawn(super::neutral_test_host(), None);
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut snapshot = loop {
            if let Some(snapshot) = worker.latest() {
                break (*snapshot).clone();
            }
            assert!(Instant::now() < deadline, "neutral worker did not publish");
            std::thread::sleep(Duration::from_millis(1));
        };
        worker.shutdown();
        snapshot.service_diagnostics = serde_json::json!({
            "fixture.service": {"writes": 7, "last_error": null, "opaque": [false, 3]}
        });
        active.finish(Some(&snapshot), None, Some("test interruption"));
        let report: serde_json::Value = serde_json::from_slice(
            &std::fs::read(active.folder.join("native-frame-report.json")).unwrap(),
        )
        .unwrap();
        assert_eq!(
            report["render_success_samples"],
            serde_json::json!([true, false])
        );
        assert_eq!(report["error_samples"], serde_json::json!([false, true]));
        assert_eq!(
            report["window_visible_samples"],
            serde_json::json!([true, null])
        );
        assert_eq!(report["game_status_samples"].as_array().unwrap().len(), 2);
        assert_eq!(
            report["service_diagnostics_final"],
            snapshot.service_diagnostics
        );
        let auto = super::timing_tests::benchmark();
        assert!(
            auto.watchdog_reason(auto.started + Duration::from_secs(45))
                .unwrap()
                .starts_with("45-second")
        );
    }

    fn presentation(serial: u64) -> FramePresentation {
        FramePresentation {
            actor_id: 1,
            epoch: 1,
            serial,
            source_revision: 1,
            camera: module_engine_core::Camera::default(),
            provenance: module_engine_host::game_host::PresentationProvenance {
                generation: 1,
                previous_tick: 58 + serial,
                current_tick: 59 + serial,
                previous_time: (58 + serial) as f64 / 60.,
                current_time: (59 + serial) as f64 / 60.,
                alpha: 1.,
                visual_time: (59 + serial) as f64 / 60.,
                origin: module_engine_host::game_host::PresentationOrigin::CommittedState,
            },
        }
    }

    #[test]
    fn extra_egui_passes_accumulate_into_one_completed_callback_sample() {
        let mut benchmark = benchmark();
        let started = Instant::now();
        benchmark.record_ui_pass(Some(sample(started)), 1., 0.2);
        benchmark.record_ui_pass(None, 3., 0.5);
        benchmark.complete_previous(started + Duration::from_millis(16), Some(0.008));
        assert_eq!(benchmark.samples.len(), 1);
        let completed = &benchmark.samples[0];
        assert_eq!(completed.ui_calls, 2);
        assert_eq!(completed.player_ui_ms, 4.);
        assert!((completed.hud_ms - 0.7).abs() < 1e-9);
        assert_eq!(completed.callback_period_ms, 16.);
        assert_eq!(
            completed.conversion_enqueue_ms, 0.5,
            "texture conversion is dispatched once per UI frame"
        );
        assert_eq!(
            completed.step_ms, 2.,
            "an additional UI pass cannot multiply worker costs"
        );
    }

    #[test]
    fn worker_completion_observation_and_age_remain_distinct_and_missing_time_is_not_fabricated() {
        let mut benchmark = benchmark();
        let start = Instant::now();
        benchmark.observe_game_frame(
            start + Duration::from_millis(5),
            Some(start),
            Some(&presentation(1)),
            true,
        );
        benchmark.observe_game_frame(
            start + Duration::from_millis(25),
            Some(start + Duration::from_millis(10)),
            Some(&presentation(2)),
            true,
        );
        benchmark.observe_game_frame(
            start + Duration::from_millis(30),
            Some(start + Duration::from_millis(10)),
            Some(&presentation(2)),
            false,
        );
        assert_eq!(benchmark.game_frames.len(), 2);
        assert_eq!(benchmark.observed_game_frames.len(), 2);
        assert_eq!(
            benchmark.game_frames[1].duration_since(benchmark.game_frames[0]),
            Duration::from_millis(10)
        );
        assert_eq!(
            benchmark.observed_game_frames[1].duration_since(benchmark.observed_game_frames[0]),
            Duration::from_millis(20)
        );
        assert_eq!(benchmark.frame_ages_ms, [5., 15.]);
        benchmark.observe_game_frame(
            start + Duration::from_millis(40),
            None,
            Some(&presentation(3)),
            true,
        );
        assert_eq!(
            benchmark.game_frames.len(),
            2,
            "UI observation time cannot masquerade as worker completion"
        );
        assert_eq!(benchmark.observed_game_frames.len(), 3);
        assert_eq!(benchmark.missing_completion_timestamps, 1);
    }

    #[test]
    fn new_texture_without_new_successful_frame_identity_cannot_raise_measured_fps() {
        let mut benchmark = benchmark();
        let start = Instant::now();
        let mut first = presentation(1);
        first.provenance.alpha = 0.;
        first.provenance.visual_time = first.provenance.previous_time;
        benchmark.observe_game_frame(start, Some(start), Some(&first), true);
        // Even if a caller allocates another texture/Arc, its old completed
        // presentation cannot be credited a second time with a new timestamp.
        benchmark.observe_game_frame(
            start + Duration::from_millis(8),
            Some(start + Duration::from_millis(8)),
            Some(&first),
            true,
        );
        assert_eq!(benchmark.game_frames.len(), 1);
        assert_eq!(benchmark.presentations.len(), 1);
        assert_eq!(benchmark.repeated_frame_identities, 1);
        let mut fabricated = first.clone();
        fabricated.serial = 2;
        fabricated.provenance.origin =
            module_engine_host::game_host::PresentationOrigin::InterpolatedPose;
        benchmark.observe_game_frame(
            start + Duration::from_millis(9),
            Some(start + Duration::from_millis(9)),
            Some(&fabricated),
            true,
        );
        assert_eq!(benchmark.game_frames.len(), 1);
        assert_eq!(benchmark.invalid_presentation_metadata, 1);
        let mut interpolated = first.clone();
        interpolated.serial = 2;
        interpolated.provenance.alpha = 0.5;
        interpolated.provenance.visual_time = 59.5 / 60.;
        interpolated.provenance.origin =
            module_engine_host::game_host::PresentationOrigin::InterpolatedPose;
        benchmark.observe_game_frame(
            start + Duration::from_millis(16),
            Some(start + Duration::from_millis(16)),
            Some(&interpolated),
            true,
        );
        assert_eq!(benchmark.game_frames.len(), 2);
        assert_eq!(benchmark.presentations[1].metadata.provenance.alpha, 0.5);
    }

    #[test]
    fn missing_provenance_nonfinite_alpha_and_invalid_completion_time_stay_invalid() {
        let mut benchmark = benchmark();
        let start = Instant::now();
        benchmark.observe_game_frame(start, Some(start), None, true);
        let mut invalid = presentation(1);
        invalid.provenance.alpha = f64::NAN;
        benchmark.observe_game_frame(start, Some(start), Some(&invalid), true);
        benchmark.observe_game_frame(
            start,
            Some(start + Duration::from_millis(1)),
            Some(&presentation(1)),
            true,
        );
        assert!(benchmark.game_frames.is_empty());
        assert_eq!(benchmark.missing_frame_metadata, 1);
        assert_eq!(benchmark.invalid_presentation_metadata, 1);
        assert_eq!(benchmark.invalid_completion_timestamps, 1);
        benchmark.observe_game_frame(start, Some(start), Some(&presentation(1)), true);
        benchmark.observe_game_frame(
            start + Duration::from_millis(1),
            Some(start),
            Some(&presentation(2)),
            true,
        );
        assert_eq!(benchmark.game_frames.len(), 1);
        assert_eq!(benchmark.invalid_completion_timestamps, 2);
        assert_eq!(benchmark.game_frames[0], start);
    }
}

#[cfg(all(test, feature = "arpg"))]
pub use module_engine_arpg::ui::{draw_hud, read_input, screen_point, telegraph_shape};

fn save_notice(
    ctx: &egui::Context,
    pending: bool,
    unsaved: bool,
    error: Option<&str>,
    right: &mut bool,
) -> bool {
    let detailed = error.is_some() || (unsaved && !pending);
    // Area remembers its last size. A failed publication must never inherit
    // the narrow width of the earlier Saved badge, even after a resize.
    // Keep the game-specific status and control strips clear. The side
    // belongs to this Player session, never to the authored HUD or save.
    let screen = ctx.content_rect();
    let inset = (screen.height() * 0.15).min(108.);
    let (anchor, x) = if *right {
        (egui::Align2::RIGHT_CENTER, -12.)
    } else {
        (egui::Align2::LEFT_CENTER, 12.)
    };
    egui::Area::new(egui::Id::new(("save publication status", detailed)))
        .order(egui::Order::Foreground)
        .anchor(anchor, Vec2::new(x, -0.1 * screen.height()))
        .constrain_to(screen.shrink2(Vec2::new(0., inset)))
        .interactable(detailed)
        .show(ctx, |ui| {
            let frame = egui::Frame::popup(ui.style());
            let width = screen.width() - 24. - frame.total_margin().sum().x;
            frame
                .show(ui, |ui| {
                    if !detailed {
                        // The previous frame may have measured a narrower label.
                        ui.add(
                            egui::Label::new(if pending { "Saving…" } else { "Saved" }).extend(),
                        );
                        return false;
                    }
                    ui.set_width(width.clamp(0., 300.));
                    ui.label(if pending {
                        "Saving…"
                    } else {
                        "Progress not saved"
                    });
                    let retry = ui
                        .horizontal_wrapped(|ui| {
                            let retry = unsaved && !pending && ui.button("Retry save").clicked();
                            if width > 300.
                                && ui
                                    .button(if *right { "Move left" } else { "Move right" })
                                    .clicked()
                            {
                                *right = !*right;
                            }
                            retry
                        })
                        .inner;
                    if let Some(error) = error {
                        egui::ScrollArea::vertical()
                            .max_height((ctx.content_rect().height() - 120.).clamp(40., 120.))
                            .show(ui, |ui| {
                                ui.colored_label(egui::Color32::LIGHT_RED, error);
                            });
                    }
                    retry
                })
                .inner
        })
        .inner
}

// RetrySaves reaches all services. One full queue must not authorize retrying
// a different slot that failed, even when that slot is now idle.
fn can_retry_saves_on_close(diagnostics: &serde_json::Value) -> bool {
    let Some(services) = diagnostics.as_object() else {
        return false;
    };
    let mut retry = false;
    for service in services.values() {
        if service["mode"] == "sync" && service["unsaved"] == true {
            return false;
        }
        if service["mode"] != "background" {
            continue;
        }
        if service["unsaved"] == true || !service["last_error"].is_null() {
            if service["retry_on_close"] != true {
                return false;
            }
            retry = true;
        }
    }
    retry
}

#[cfg(test)]
mod save_close_tests {
    use super::*;

    #[test]
    fn retry_is_readable_after_a_compact_saved_badge_and_resize() {
        let ctx = egui::Context::default();
        let error = "Cannot publish persistence save: Access is denied (os error 5); previous save preserved";
        let mut right = false;
        for (width, height, failed, pending) in [
            (1280., 720., false, false),
            (1280., 720., true, false),
            (300., 360., true, false),
            (640., 360., true, false),
            (640., 360., false, true),
            (640., 360., false, false),
        ] {
            let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(width, height));
            // Let the area finish its sizing pass and observe the settled frame.
            for frame in 0..3 {
                let output = ctx.run_ui(
                    egui::RawInput {
                        screen_rect: Some(screen),
                        ..Default::default()
                    },
                    |ui| {
                        assert!(!save_notice(
                            ui.ctx(),
                            pending,
                            failed,
                            failed.then_some(error),
                            &mut right
                        ));
                    },
                );
                if frame == 2 {
                    let id = egui::Id::new(("save publication status", failed));
                    let panel = egui::AreaState::load(&ctx, id).unwrap().rect();
                    assert!(panel.top() >= height * 0.12 && panel.bottom() <= height * 0.88);
                    for text in if failed {
                        &["Progress not saved", "Retry save"][..]
                    } else if pending {
                        &["Saving…"][..]
                    } else {
                        &["Saved"][..]
                    } {
                        let readable = output.shapes.iter().any(|shape| {
                            matches!(&shape.shape, egui::Shape::Text(t)
                                if t.galley.text() == *text && t.galley.rows.len() == 1
                                && screen.contains_rect(t.visual_bounding_rect()))
                        });
                        assert!(readable, "{text} at {width} points");
                    }
                }
                output.drop_without_applying_deltas();
            }
        }
    }

    #[test]
    fn moving_the_notice_never_requests_a_retry() {
        let ctx = egui::Context::default();
        let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(1280., 720.));
        let mut right = false;
        let mut draw = |events, label: &str| {
            let mut retry = false;
            let output = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(screen),
                    events,
                    ..Default::default()
                },
                |ui| {
                    retry |= save_notice(ui.ctx(), false, true, Some("Access denied"), &mut right);
                },
            );
            let center = output.shapes.iter().find_map(|shape| match &shape.shape {
                egui::Shape::Text(t) if t.galley.text() == label => {
                    Some(t.visual_bounding_rect().center())
                }
                _ => None,
            });
            output.drop_without_applying_deltas();
            (center, retry)
        };
        for (label, on_right, expect_retry) in [
            ("Move right", false, false),
            ("Move left", true, false),
            ("Retry save", false, true),
        ] {
            for _ in 0..2 {
                assert!(!draw(vec![], label).1);
            }
            let (pos, retry) = draw(vec![], label);
            assert!(!retry);
            let pos = pos.expect("visible control");
            assert_eq!(pos.x > screen.center().x, on_right);
            for pressed in [true, false] {
                let events = vec![
                    egui::Event::PointerMoved(pos),
                    egui::Event::PointerButton {
                        pos,
                        button: egui::PointerButton::Primary,
                        pressed,
                        modifiers: egui::Modifiers::NONE,
                    },
                ];
                assert_eq!(draw(events, label).1, !pressed && expect_retry);
            }
        }
    }

    #[test]
    fn closing_retries_only_a_drained_capacity_refusal_and_no_failed_slot() {
        let mut services = serde_json::json!({"one": {
            "mode":"background", "unsaved":true, "error_kind":"busy"
        }});
        assert!(!can_retry_saves_on_close(&services));
        services["one"]["retry_on_close"] = serde_json::json!(true);
        assert!(can_retry_saves_on_close(&services));
        for available in [false, true] {
            services["two"] =
                serde_json::json!({"mode":"sync", "unsaved":true, "retry_available":available});
            assert!(!can_retry_saves_on_close(&services));
        }
        services["two"] = serde_json::json!({
            "mode":"background", "unsaved":true, "last_error":"write failure"
        });
        assert!(!can_retry_saves_on_close(&services));
    }

    fn player() -> Player {
        Player::new_with_target(neutral_test_host(), &egui::Context::default(), None, None)
    }

    #[test]
    fn player_without_a_save_service_keeps_the_original_direct_close_path() {
        let mut player = player();
        assert_eq!(player.save_mode, SaveCloseMode::Direct);
        let ctx = egui::Context::default();
        let mut output = ctx.run_ui(Default::default(), |ui| player.request_close(ui.ctx()));
        output.textures_delta.clear();
        assert!(player.save_close.is_none());
        assert!(
            output.viewport_output[&egui::ViewportId::ROOT]
                .commands
                .contains(&egui::ViewportCommand::Close)
        );
        player.worker.shutdown();
    }

    #[test]
    fn live_worker_with_unsaved_or_failed_retry_cannot_confirm_close() {
        let mut player = player();
        player.pending_commands.clear();
        player.save_mode = SaveCloseMode::Background; // UI-only failure fixture, no disk effects.
        player.save_close = Some(11);
        player
            .worker
            .try_command(WorkerCommand::BeginSaveClose { request: 11 })
            .unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        let snapshot = loop {
            if let Some(snapshot) = player.worker.latest()
                && snapshot.save_close_request == Some(11)
            {
                break snapshot;
            }
            assert!(Instant::now() < deadline);
            std::thread::yield_now();
        };
        let mut snapshot = (*snapshot).clone();
        snapshot.services_unsaved = true;
        snapshot.services_pending = false;
        snapshot.service_diagnostics = serde_json::json!({"storage":{
            "mode":"background", "last_error":"retry refused: previous file preserved", "error_kind":"retry"
        }});
        player.snapshot = Some(Arc::new(snapshot.clone()));
        let ctx = egui::Context::default();
        let mut output = ctx.run_ui(Default::default(), |ui| player.save_ui(ui.ctx()));
        output.textures_delta.clear();
        assert!(player.worker.is_alive());
        assert!(!player.save_close_permitted);
        assert!(
            !output.viewport_output[&egui::ViewportId::ROOT]
                .commands
                .contains(&egui::ViewportCommand::Close)
        );
        // A published-looking flag cannot erase an explicit failure.
        snapshot.services_unsaved = false;
        player.snapshot = Some(Arc::new(snapshot.clone()));
        let mut output = ctx.run_ui(Default::default(), |ui| player.save_ui(ui.ctx()));
        output.textures_delta.clear();
        assert!(!player.save_close_permitted);
        assert!(
            !output.viewport_output[&egui::ViewportId::ROOT]
                .commands
                .contains(&egui::ViewportCommand::Close)
        );
        snapshot.service_diagnostics["storage"]["last_error"] = serde_json::Value::Null;
        player.snapshot = Some(Arc::new(snapshot));
        let mut output = ctx.run_ui(Default::default(), |ui| player.save_ui(ui.ctx()));
        output.textures_delta.clear();
        assert!(player.save_close_permitted);
        assert!(
            output.viewport_output[&egui::ViewportId::ROOT]
                .commands
                .contains(&egui::ViewportCommand::Close)
        );
        player.worker.shutdown();
    }
}

#[cfg(all(test, windows, feature = "g1", feature = "persistence"))]
pub(crate) fn retry_rejected_save_on_exit(host: GameHost) {
    // Exercise the real actor and close dialog without creating a native window.
    let ctx = egui::Context::default();
    let mut player = Player::new_with_target(host, &ctx, None, None);
    player.pending_commands.clear();
    assert_eq!(player.save_mode, SaveCloseMode::Synchronous);
    let deadline = Instant::now() + Duration::from_secs(10);
    let frame = |player: &mut Player, events: Vec<egui::Event>| {
        let input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1280., 720.))),
            events,
            ..Default::default()
        };
        let output = ctx.run_ui(input, |ui| {
            player.snapshot = player.worker.latest();
            if player.save_close.is_none() {
                player.request_close(ui.ctx());
            }
            player.save_ui(ui.ctx());
        });
        let closed = output.viewport_output[&egui::ViewportId::ROOT]
            .commands
            .contains(&egui::ViewportCommand::Close);
        let retry = output.shapes.iter().find_map(|shape| match &shape.shape {
            egui::Shape::Text(t) if t.galley.text() == "Retry save" => {
                Some(t.visual_bounding_rect().center())
            }
            _ => None,
        });
        output.drop_without_applying_deltas();
        assert!(
            Instant::now() < deadline,
            "missing worker acknowledgement or retry"
        );
        (closed, retry)
    };
    loop {
        assert!(!frame(&mut player, vec![]).0);
        if player.snapshot.as_ref().is_some_and(|s| {
            s.save_close_request == Some(1) && s.services_unsaved && !s.services_pending
        }) {
            break;
        }
        std::thread::sleep(Duration::from_millis(1));
    }
    for _ in 0..3 {
        assert!(!frame(&mut player, vec![]).0);
    }
    let (closed, pos) = frame(&mut player, vec![]);
    assert!(!closed && !player.save_close_permitted && !player.save_close_retry_sent);
    let pos = pos.expect("explicit retry is visible");
    assert!(!frame(&mut player, vec![egui::Event::PointerMoved(pos)]).0);
    for pressed in [true, false] {
        assert!(
            !frame(
                &mut player,
                vec![egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: egui::Modifiers::NONE,
                }]
            )
            .0
        );
    }
    while !frame(&mut player, vec![]).0 {
        std::thread::sleep(Duration::from_millis(1));
    }
    assert!(player.save_close_permitted);
    assert!(!player.snapshot.as_ref().unwrap().services_unsaved);
    player.worker.shutdown();
}

#[cfg(test)]
fn neutral_test_host() -> GameHost {
    use module_engine_core::*;
    let root = std::env::temp_dir().canonicalize().unwrap();
    let composition =
        CompositionContext::new(ModuleRegistry::builtin(), SystemRegistry::builtin()).unwrap();
    let mut document = demo_document(WorldKind::Ecs);
    document.custom_sources.clear();
    document.root.nodes.retain(|node| {
        matches!(
            node.id.as_str(),
            "world" | "extract" | "renderer" | "viewport"
        )
    });
    document
        .root
        .edges
        .retain(|edge| matches!(edge.from_node.as_str(), "world" | "extract" | "renderer"));
    document.game = Some(GameProject::empty());
    let profile = module_engine_project::EngineProfile::new(
        "fixture.player-ui",
        "1",
        module_engine_project::EngineBlueprint {
            root: document.root.clone(),
            engine: document.engine.clone(),
            custom_sources: document.custom_sources.clone(),
            shader_sources: document.shader_sources.clone(),
            default_execution: document.game.as_ref().unwrap().execution.clone(),
            available_modules: composition
                .required_contracts(&document)
                .unwrap()
                .module_versions
                .into_keys()
                .collect(),
        },
    )
    .unwrap();
    document.engine_profile = Some(profile.document_value().unwrap());
    composition
        .capture_lock(&document, profile.identity, None)
        .unwrap()
        .apply_to(&mut document);
    GameHost::build(
        document,
        composition,
        module_engine_host::HostOptions {
            asset_root: root,
            backend_root: None,
            compile_root: None,
            render: module_engine_host::RenderMode::Graph,
            services: module_engine_host_services::HostServiceRegistry::new(),
            script_runtimes: crate::script_runtime_registry().unwrap(),
            services_enabled: false,
        },
        None,
    )
    .unwrap()
}

#[cfg(all(test, feature = "arpg"))]
mod tests {
    use super::*;
    use module_engine_arpg::{ArpgInput, GameInputExt};
    use module_engine_core::{Camera, GameState};

    #[test]
    fn player_restart_reaches_paused_full_mailbox_and_cancels_unsent_old_actions() {
        let host = neutral_test_host();
        let mut player = Player::new(host, &egui::Context::default(), None);
        player.pending_commands.clear(); // The actor starts paused for this fixture.
        let edge = ArpgInput {
            interact: true,
            ..Default::default()
        }
        .into_input();
        let mut accepted = 0;
        while accepted < 128 {
            if player.worker.submit_input(edge.clone()).is_ok() {
                accepted += 1;
            } else {
                std::thread::yield_now();
            }
        }
        // Reproduce both queues full while the paused/faulted actor cannot
        // consume attacks. R must bypass these obsolete local and remote edges.
        player.pending_inputs = VecDeque::from(vec![edge; 128]);
        player.dispatch(GameInput {
            restart: true,
            ..Default::default()
        });
        let deadline = Instant::now() + std::time::Duration::from_secs(5);
        loop {
            player.dispatch(GameInput::default());
            if let Some(snapshot) = player.worker.latest()
                && snapshot.epoch == 1
            {
                assert_eq!(snapshot.state.tick, 0);
                assert!(snapshot.input_ack > 128);
                assert!(snapshot.cancelled_input_ack >= 128);
                assert!(player.pending_inputs.is_empty());
                break;
            }
            assert!(
                Instant::now() < deadline,
                "Player R did not reach the full paused actor"
            );
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        player.worker.shutdown();
    }

    #[test]
    fn hud_reads_owned_snapshot_without_requiring_optional_boss_health() {
        let game = module_engine_two_arenas::demo_project();
        let mut boss = game
            .scenes
            .keys()
            .flat_map(|scene| game.resolve_scene(scene).unwrap())
            .find(|entity| entity.components.contains_key("boss"))
            .unwrap();
        boss.components.remove("health");
        let mut state: GameState = serde_json::from_value(serde_json::json!({
            "scene":"test", "time":0., "tick":0, "status":"Playing", "entities":{}, "transition":null
        })).unwrap();
        state.world.upsert_entity(boss).unwrap();
        let original = state.clone();
        let context = egui::Context::default();
        let mut output = context.run_ui(egui::RawInput::default(), |ui| {
            let rect = Rect::from_min_size(Pos2::ZERO, Vec2::new(800., 600.));
            assert!(!draw_hud(ui, rect, &state, Camera::default(), None));
        });
        output.textures_delta.clear();
        assert_eq!(state, original);
    }

    fn input_frame(
        ctx: &egui::Context,
        events: Vec<egui::Event>,
        focus_text: bool,
        focused: bool,
    ) -> GameInput {
        let mut result = GameInput::default();
        let raw = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(800., 600.))),
            focused,
            events,
            ..Default::default()
        };
        let mut output = ctx.run_ui(raw, |ui| {
            let mut code = String::new();
            let text = ui.put(
                Rect::from_min_max(Pos2::ZERO, Pos2::new(180., 30.)),
                egui::TextEdit::singleline(&mut code).id(egui::Id::new("code")),
            );
            if focus_text {
                text.request_focus();
            }
            let rect = Rect::from_min_max(Pos2::new(0., 40.), Pos2::new(800., 600.));
            let response = ui.interact(rect, egui::Id::new("game-viewport"), Sense::click());
            result = read_input(ui, &response, rect, Camera::default());
        });
        // Headless tests intentionally do not upload the font texture.
        output.textures_delta.clear();
        result
    }

    fn mouse(pressed: bool) -> Vec<egui::Event> {
        vec![
            egui::Event::PointerMoved(Pos2::new(400., 300.)),
            egui::Event::PointerButton {
                pos: Pos2::new(400., 300.),
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: egui::Modifiers::NONE,
            },
        ]
    }
    fn key_w(pressed: bool) -> egui::Event {
        egui::Event::Key {
            key: egui::Key::W,
            physical_key: Some(egui::Key::W),
            pressed,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        }
    }

    #[test]
    fn viewport_focus_keeps_keyboard_and_press_attacks_but_code_focus_blocks_them() {
        let ctx = egui::Context::default();
        input_frame(&ctx, vec![], false, true);
        assert!(input_frame(&ctx, mouse(true), false, true).attack());
        assert!(!input_frame(&ctx, mouse(false), false, true).attack());
        let movement = input_frame(&ctx, vec![key_w(true)], false, true);
        assert_eq!(movement.movement(), [0., -1.]);
        let next = input_frame(&ctx, mouse(true), false, true);
        assert!(next.attack());
        assert_eq!(next.movement(), [0., -1.]);
        let editing = input_frame(&ctx, mouse(false), true, true);
        assert_eq!(editing, GameInput::default());
        assert_eq!(
            input_frame(&ctx, vec![], false, false),
            GameInput::default()
        );
    }

    #[test]
    fn percentile_summary_counts_slow_frames_without_rounding_to_sixty_fps() {
        let result = timing_summary(vec![10., 20., 30., 40.]).unwrap();
        assert_eq!(result.mean_ms, 25.);
        assert_eq!(result.median_ms, 25.);
        assert_eq!(result.p95_ms, 40.);
        assert_eq!(result.max_ms, 40.);
        assert!(timing_summary(vec![]).is_none());
        assert!(timing_summary(vec![16.8; 120]).unwrap().mean_ms > FRAME_BUDGET_MS);
    }

    #[test]
    fn full_circle_warning_excludes_center_and_wide_sectors_use_explicit_triangles() {
        let camera = Camera {
            yaw: 0.,
            pitch: 0.95,
            distance: 21.,
            target: [0.; 3],
        };
        let rect = Rect::from_min_size(Pos2::ZERO, Vec2::new(1920., 1080.));
        let mut warning = module_engine_arpg::AttackTelegraph {
            attacker: 100,
            attacker_lifetime: None,
            attacker_player: None,
            center: [0.; 3],
            direction: [1., 0.],
            range: 3.,
            arc: 6.3,
            progress: 0.5,
        };
        let center = screen_point(camera, warning.center, rect).unwrap();
        match telegraph_shape(camera, &warning, rect).unwrap() {
            egui::Shape::Path(path) => {
                assert!(path.closed);
                assert_eq!(path.points.len(), 28);
                assert!(path.points.iter().all(|p| p.distance(center) > 10.));
            }
            _ => panic!("Full-circle telegraph must have one convex boundary"),
        }
        warning.arc = 4.5;
        match telegraph_shape(camera, &warning, rect).unwrap() {
            egui::Shape::Vec(shapes) => match &shapes[0] {
                egui::Shape::Mesh(mesh) => {
                    assert_eq!(mesh.vertices.len(), 30);
                    assert_eq!(mesh.indices.len(), 28 * 3);
                    assert!(
                        mesh.indices
                            .as_chunks::<3>()
                            .0
                            .iter()
                            .all(|triangle| triangle[0] == 0)
                    );
                }
                _ => panic!("Wide sector fill must use a triangle fan"),
            },
            _ => panic!("Wide sector must not enter convex-polygon tessellation"),
        }
    }
}
