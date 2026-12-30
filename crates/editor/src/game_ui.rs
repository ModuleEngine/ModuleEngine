//! Authored scenes and staged execution graphs. Play never writes authored data.
#[path = "game_timing_overlay.rs"]
mod game_timing_overlay;
#[path = "graph_apply.rs"]
mod graph_apply;
#[path = "hierarchy_ui.rs"]
mod hierarchy_ui;
#[path = "inspector_drafts.rs"]
mod inspector_drafts;
#[path = "game_ui/system_navigation.rs"]
mod system_navigation;
use crate::player::update_render_diagnostic;
use crate::{
    activity::{ActivitySnapshot, BuildProgress},
    canvas::{self, CanvasAction, CanvasEdge, CanvasNode, CanvasPort, CanvasState},
    game_host::{self, GameHost},
    game_worker::{CustomApplyMode, GameSnapshot, GameWorker, WorkerCommand},
    player,
};
use eframe::egui::{self, Color32, Vec2};
pub use hierarchy_ui::{HierarchyAction, SceneMenuAction};
use module_engine_core::*;
use system_navigation::{SystemLibrary, SystemNodeFocus};
#[cfg(feature = "verification")]
impl GameWorkbench {
    pub(super) fn diagnostic_pending(&mut self, document: &GraphDocument, kind: &str) {
        let game = document.game.as_ref().unwrap();
        if kind == "inspector" {
            let objects = game.resolve_scene(&game.entry_scene).unwrap();
            let object = objects
                .iter()
                .find(|o| {
                    o.object.id == 1
                        && o.components
                            .get("actor")
                            .is_some_and(|a| a["team"] == "player")
                })
                .expect("Real stock player actor");
            assert_eq!(object.components["actor"]["speed"], serde_json::json!(6.0));
            let base = object.components.clone();
            self.inspector_drafts.activate(
                (game.entry_scene.clone(), object.object.id),
                base,
                BTreeMap::new(),
                "{}".into(),
                &mut self.component_drafts,
                &mut self.advanced,
            );
            self.component_drafts.get_mut("actor").unwrap()["speed"] = serde_json::json!(6.731);
            assert!(self.has_inspector_drafts());
        } else {
            self.graph_base = Some(game.execution.clone());
            let mut graph = game.execution.clone();
            graph
                .stages
                .first_mut()
                .unwrap()
                .name
                .push_str(" pending V050");
            self.graph_draft = Some(graph);
            assert!(self.has_graph_draft());
        }
    }
    pub(super) fn diagnostic_pending_snapshot(&self) -> Value {
        serde_json::json!({"inspector":self.inspector_drafts.diagnostic_snapshot(&self.component_drafts,&self.advanced),"graph":self.graph_draft,"base":self.graph_base,"text":self.graph_text,"text_dirty":self.graph_text_dirty})
    }
}

#[cfg(test)]
use module_engine_editor_composition::arpg::{ArpgInput, ExecutionGraphExt, GameInputExt};
#[cfg(test)]
use module_engine_editor_composition::two_arenas::ProjectExt;
#[cfg(any(test, feature = "verification"))]
use module_engine_script::ProgramStoreStats;
use module_engine_script::{CompiledProgramStore, CompiledScript, JobLease, ScriptInput};
#[cfg(test)]
use module_engine_script::{ScriptCompiler, ScriptKind};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    path::{Path, PathBuf},
    sync::{Arc, mpsc},
    time::Duration,
};
/// The document owner decides whether an Inspector edit is accepted. Keeping
/// these acknowledgements next to the candidate makes rejection a simple drop.
#[derive(Default)]
pub(crate) struct InspectorChanges {
    fields: Vec<(String, Option<Value>)>,
    raw: bool,
}

struct InspectorSource {
    activity: CompositionActivity,
    manifest: module_engine_project::AssetManifest,
    resolved: Vec<GameEntity>,
    draft_schemas: BTreeMap<String, Value>,
    raw: Option<String>,
}

impl InspectorSource {
    fn prepare(
        ui: &mut egui::Ui,
        document: &GraphDocument,
        game: &GameProject,
        composition: &CompositionContext,
        scene: &str,
        selected: Option<u64>,
    ) -> Result<Self, String> {
        let mut show_error = |error: String| {
            ui.colored_label(Color32::LIGHT_RED, &error);
            error
        };
        let activity = composition.activity(document).map_err(&mut show_error)?;
        let manifest = module_engine_project::AssetManifest::from_value(&document.asset_manifest)?;
        let asset_paths = manifest.asset_paths();
        let validation = ComponentValidationContext {
            scenes: &game.scenes,
            modules: &activity.modules,
            asset_paths: Some(&asset_paths),
            active_components: Some(&activity.components),
        };
        let resolved = game
            .resolve_scene_with_context(scene, &composition.systems, &validation)
            .map_err(show_error)?;
        let schemas = composition.systems.components();
        let raw = selected
            .and_then(|id| {
                game.scenes[scene]
                    .objects
                    .iter()
                    .find(|object| object.object.id == id)
            })
            .map(|object| {
                serde_json::to_string_pretty(&json!({
                    "components": object.components,
                    "overrides": object.overrides,
                    "references": object.references,
                }))
                .unwrap_or_default()
            });
        let draft_schemas = if raw.is_some() {
            activity
                .components
                .iter()
                .filter_map(|name| {
                    schemas
                        .schema(name)
                        .map(|schema| (name.clone(), serde_json::to_value(schema).unwrap()))
                })
                .collect()
        } else {
            BTreeMap::new()
        };
        Ok(Self {
            activity,
            manifest,
            resolved,
            draft_schemas,
            raw,
        })
    }
}

struct InspectorCache {
    revision: u64,
    backend: PathBuf,
    scene: String,
    selected: Option<u64>,
    prepared: Arc<(CompositionContext, InspectorSource)>,
}

struct HostPreparation {
    document: GraphDocument,
    context: PreparationContext,
    receiver: mpsc::Receiver<Result<GameHost, String>>,
    progress: BuildProgress,
    dependencies: game_host::ShaderDependencyWatch,
    _job: Option<JobLease>,
}
impl HostPreparation {
    fn retire(mut self) {
        self._job.take();
        retire_in_background(self);
    }
}
impl Drop for HostPreparation {
    fn drop(&mut self) {
        self._job.take();
        let receiver = std::mem::replace(&mut self.receiver, mpsc::channel().1);
        retire_in_background(receiver);
    }
}
fn retire_in_background(value: impl Send + 'static) {
    let _ = module_engine_script::spawn_job(move |_| drop(value));
}
#[derive(Clone, PartialEq, Eq)]
struct PreparationContext {
    root: PathBuf,
    backend_root: PathBuf,
    compile_root: Option<PathBuf>,
    kind: WorldKind,
}
/// Requested paths/world paired with their canonical preparation context.
type CachedPreparationContext = (
    PathBuf,
    Option<PathBuf>,
    Option<PathBuf>,
    WorldKind,
    PreparationContext,
);
enum DocumentCandidate<'a> {
    Borrowed(&'a GraphDocument),
    Shared(Arc<GraphDocument>),
}
impl std::ops::Deref for DocumentCandidate<'_> {
    type Target = GraphDocument;
    fn deref(&self) -> &GraphDocument {
        match self {
            Self::Borrowed(document) => document,
            Self::Shared(document) => document,
        }
    }
}
impl DocumentCandidate<'_> {
    fn as_ref(&self) -> &GraphDocument {
        self
    }
    fn into_owned(self) -> GraphDocument {
        match self {
            Self::Borrowed(document) => document.clone(),
            Self::Shared(document) => Arc::unwrap_or_clone(document),
        }
    }
}
#[derive(Default, Clone, Copy, Debug, serde::Serialize)]
pub struct WorkbenchPerformance {
    pub context_resolutions: u64,
    pub normalized_document_clones: u64,
    pub game_render_calls: u64,
    pub game_frame_reuses: u64,
}
#[derive(Clone, Copy, PartialEq)]
struct GameFrameKey {
    revision: u64,
    camera: Camera,
    size: [usize; 2],
    tick: u64,
    time: f64,
}
#[derive(Default)]
struct GameFrameCache {
    key: Option<GameFrameKey>,
    frame: Option<u64>,
    time: Option<f64>,
    next_play_frame: Option<f64>,
}

enum WorkerRequest {
    Document(Arc<GraphDocument>),
    Custom(String),
    Restart,
}
impl GameFrameCache {
    fn should_render(&mut self, key: GameFrameKey, frame: u64, now: f64, playing: bool) -> bool {
        let age = self.time.map_or(f64::INFINITY, |previous| {
            if now < previous {
                f64::INFINITY
            } else {
                now - previous
            }
        });
        if self.frame == Some(frame)
            || (playing
                && self.next_play_frame.is_some_and(|due| now + 0.001 < due)
                && age.is_finite())
            || (self.key == Some(key) && age < 0.25)
        {
            return false;
        }
        self.key = Some(key);
        self.frame = Some(frame);
        self.time = Some(now);
        self.next_play_frame = if playing {
            let due = self
                .next_play_frame
                .filter(|due| (now - due).abs() < 0.25)
                .unwrap_or(now);
            // Advance the 60 Hz clock, not the last submission timestamp. Small
            // vsync jitter must not turn a 60 Hz GUI into a 30 Hz Game viewport.
            let skipped = ((now - due) * 60.).floor().max(0.);
            Some(due + (skipped + 1.) / 60.)
        } else {
            None
        };
        true
    }
}

fn stopped_game_hint(ui: &egui::Ui, rect: egui::Rect) {
    let text = ui.painter().layout_no_wrap(
        "Press Play to run the game".into(),
        egui::FontId::proportional(14.),
        Color32::LIGHT_GRAY,
    );
    let origin = rect.left_top() + Vec2::splat(12.);
    ui.painter().rect_filled(
        egui::Rect::from_min_size(origin, text.size() + Vec2::splat(16.)),
        4.,
        Color32::from_rgba_unmultiplied(16, 22, 32, 220),
    );
    ui.painter()
        .galley(origin + Vec2::splat(8.), text, Color32::LIGHT_GRAY);
}

pub(crate) fn remove_execution_nodes(graph: &mut ExecutionGraph, ids: &BTreeSet<String>) {
    for stage in &mut graph.stages {
        stage.nodes.retain(|node| !ids.contains(&node.id));
        for node in &mut stage.nodes {
            node.after.retain(|id| !ids.contains(id));
        }
    }
}

struct TemplateDraft {
    base: Prefab,
    value: Prefab,
}

pub(crate) struct PoseAlternatives {
    pub object: String,
    pub model: Option<std::sync::Arc<module_engine_content::LoadedModel>>,
    pub selected: Option<&'static module_engine_core::PoseSolver>,
}

pub struct GameWorkbench {
    modules: ModuleRegistry,
    // Code outlives Stop; mutable script instances and Game actors do not.
    programs: Arc<CompiledProgramStore>,
    pub host: Option<GameHost>,
    // Accepted authored baseline is separate from GameHost's live graphics
    // document: sync_document intentionally does not replace GameSession.
    game_document: Option<GraphDocument>,
    pub preview_host: Option<GameHost>,
    preview_document: Option<Arc<GraphDocument>>,
    pub scene: String,
    pub selected: Option<u64>,
    pub input: GameInput,
    aim_input: GameInput,
    texture: Option<egui::TextureHandle>,
    gpu_texture: module_engine_player::gpu_presentation::GpuTexture,
    gpu_bridge: Option<Arc<module_engine_player::gpu_presentation::GpuPresentationBridge>>,
    displayed_camera: Option<Camera>,
    displayed_settings: module_engine_core::ScriptSettingsSnapshot,
    visible_scene_owners: BTreeSet<u64>,
    pub error: Option<String>,
    render_error: Option<String>,
    component_drafts: BTreeMap<String, Value>,
    animation_models: Option<(PathBuf, module_engine_content::ContentLibrary)>,
    animation_selection_enabled: bool,
    inspector_drafts: inspector_drafts::InspectorDrafts,
    inspector_cache: Option<InspectorCache>,
    advanced: String,
    template_drafts: BTreeMap<String, TemplateDraft>,
    template_name: String,
    hierarchy: hierarchy_ui::HierarchyState,
    systems: CanvasState,
    systems_focus: Option<SystemNodeFocus>,
    systems_from_overview: Option<String>,
    systems_overview_request: bool,
    positions: BTreeMap<String, [f32; 2]>,
    positions_root: Option<PathBuf>,
    graph_request: Option<Box<GraphDocument>>,
    graph_apply: Option<Box<graph_apply::Pending>>,
    graph_draft: Option<ExecutionGraph>,
    graph_base: Option<ExecutionGraph>,
    graph_text: String,
    graph_text_dirty: bool,
    params: String,
    params_id: Option<String>,
    params_dirty: bool,
    pending: Option<(String, mpsc::Receiver<Result<CompiledScript, String>>)>,
    pending_job: Option<JobLease>,
    pending_worker_epoch: Option<(u64, u64)>,
    pub rejected: Option<(String, CompiledScript)>,
    migration: String,
    compile_root: Option<PathBuf>,
    backend_root: Option<PathBuf>,
    play_session: bool,
    deferred_preparation: bool,
    // Interactive execution has one persistent owner. Deferred preparation is
    // intentionally independent so deterministic headless callers keep the
    // synchronous GameHost contract.
    background_game: bool,
    worker: Option<GameWorker>,
    worker_snapshot: Option<Arc<GameSnapshot>>,
    worker_commands: VecDeque<WorkerCommand>,
    worker_inputs: VecDeque<GameInput>,
    worker_requests: BTreeMap<u64, WorkerRequest>,
    worker_request: u64,
    worker_playing: Option<bool>,
    worker_viewport: Option<[usize; 2]>,
    worker_view_visible: bool,
    requested_viewport: Option<[usize; 2]>,
    worker_frame: Option<Arc<Frame>>,
    profile_frames: bool,
    displayed_timings: Option<Box<FrameTimings>>,
    worker_rejected_document: Option<Arc<GraphDocument>>,
    worker_deferred_document: Option<(Arc<GraphDocument>, bool)>,
    repaint: Option<egui::Context>,
    game_preparation: Option<HostPreparation>,
    preview_preparation: Option<HostPreparation>,
    game_activity: Option<BuildProgress>,
    preview_activity: Option<BuildProgress>,
    custom_activity: Option<BuildProgress>,
    custom_errors: BTreeMap<String, String>,
    restart_error: Option<String>,
    restart_recovered: bool,
    rejected_game: Option<(GraphDocument, PreparationContext, String)>,
    rejected_preview: Option<(GraphDocument, PreparationContext, String)>,
    rejected_game_dependencies: Option<game_host::ShaderDependencyWatch>,
    rejected_preview_dependencies: Option<game_host::ShaderDependencyWatch>,
    game_context: Option<PreparationContext>,
    preview_context: Option<PreparationContext>,
    accepted_game_context: Option<PreparationContext>,
    accepted_preview_context: Option<PreparationContext>,
    last_preparation_error: Option<String>,
    resolved_context: Option<CachedPreparationContext>,
    performance: WorkbenchPerformance,
    game_frame: GameFrameCache,
    normalized_preview: Option<(GraphDocument, String, Arc<GraphDocument>)>,
}
impl Default for GameWorkbench {
    fn default() -> Self {
        Self::with_modules(
            game_host::comparison_registry()
                .cloned()
                .unwrap_or_default(),
        )
    }
}
impl GameWorkbench {
    pub(super) fn with_modules(modules: ModuleRegistry) -> Self {
        Self {
            modules,
            programs: Arc::default(),
            host: None,
            game_document: None,
            preview_host: None,
            preview_document: None,
            scene: String::new(),
            selected: Some(1),
            input: GameInput::default(),
            aim_input: GameInput::default(),
            texture: None,
            gpu_texture: Default::default(),
            gpu_bridge: None,
            displayed_camera: None,
            displayed_settings: Default::default(),
            visible_scene_owners: BTreeSet::new(),
            error: None,
            render_error: None,
            component_drafts: BTreeMap::new(),
            animation_models: None,
            animation_selection_enabled: false,
            inspector_drafts: Default::default(),
            inspector_cache: None,
            advanced: String::new(),
            template_drafts: BTreeMap::new(),
            template_name: String::new(),
            hierarchy: Default::default(),
            systems: {
                let mut canvas = CanvasState::new("game-systems");
                canvas.zoom = 0.64;
                canvas
            },
            systems_focus: None,
            systems_from_overview: None,
            systems_overview_request: false,
            positions: BTreeMap::new(),
            positions_root: None,
            graph_request: None,
            graph_apply: None,
            graph_draft: None,
            graph_base: None,
            graph_text: String::new(),
            graph_text_dirty: false,
            params: String::new(),
            params_id: None,
            params_dirty: false,
            pending: None,
            pending_job: None,
            pending_worker_epoch: None,
            rejected: None,
            migration: "null".into(),
            compile_root: None,
            backend_root: None,
            play_session: false,
            deferred_preparation: false,
            background_game: false,
            worker: None,
            worker_snapshot: None,
            worker_commands: VecDeque::new(),
            worker_inputs: VecDeque::new(),
            worker_requests: BTreeMap::new(),
            worker_request: 0,
            worker_playing: None,
            worker_viewport: None,
            worker_view_visible: false,
            requested_viewport: None,
            worker_frame: None,
            profile_frames: false,
            displayed_timings: None,
            worker_rejected_document: None,
            worker_deferred_document: None,
            repaint: None,
            game_preparation: None,
            preview_preparation: None,
            game_activity: None,
            preview_activity: None,
            custom_activity: None,
            custom_errors: BTreeMap::new(),
            restart_error: None,
            restart_recovered: false,
            rejected_game: None,
            rejected_preview: None,
            rejected_game_dependencies: None,
            rejected_preview_dependencies: None,
            game_context: None,
            preview_context: None,
            accepted_game_context: None,
            accepted_preview_context: None,
            last_preparation_error: None,
            resolved_context: None,
            performance: WorkbenchPerformance::default(),
            game_frame: GameFrameCache::default(),
            normalized_preview: None,
        }
    }
}
impl Drop for GameWorkbench {
    fn drop(&mut self) {
        self.cancel_pending_custom();
        for slot in [&mut self.game_preparation, &mut self.preview_preparation] {
            if let Some(job) = slot.take() {
                job.progress
                    .succeed("Editor closed the preparation request");
                job.retire();
            }
        }
        if self.deferred_preparation {
            for slot in [&mut self.host, &mut self.preview_host] {
                if let Some(mut host) = slot.take() {
                    host.services.stop();
                    retire_in_background(host);
                }
            }
        }
    }
}
impl GameWorkbench {
    pub fn poll_gpu_presentation(&mut self) -> Result<(), String> {
        for host in [&mut self.host, &mut self.preview_host]
            .into_iter()
            .flatten()
        {
            host.poll_authored_presentation()?;
        }
        Ok(())
    }
    pub fn has_pending_gpu_presentation(&self) -> bool {
        [&self.host, &self.preview_host]
            .into_iter()
            .flatten()
            .any(GameHost::has_pending_presentation)
    }
    pub fn set_gpu_presentation(
        &mut self,
        bridge: Option<Arc<module_engine_player::gpu_presentation::GpuPresentationBridge>>,
    ) {
        self.gpu_bridge = bridge;
    }
    fn cancel_pending_custom(&mut self) {
        self.pending_job.take();
        if let Some(pending) = self.pending.take() {
            retire_in_background(pending);
        }
    }
    pub fn performance(&self) -> WorkbenchPerformance {
        self.performance
    }
    /// Atomic counter snapshot only; native diagnostics never hash files or
    /// wait for Cargo on the UI thread.
    #[cfg(any(test, feature = "verification"))]
    pub fn program_store_stats(&self) -> ProgramStoreStats {
        self.programs.stats()
    }
    /// Most views use the authored entry scene and can borrow the document.
    /// Clone only when Scene intentionally previews another authored scene.
    fn preview_candidate<'a>(&mut self, document: &'a GraphDocument) -> DocumentCandidate<'a> {
        if document.game.as_ref().is_none_or(|game| {
            game.entry_scene == self.scene || !game.scenes.contains_key(&self.scene)
        }) {
            return DocumentCandidate::Borrowed(document);
        }
        if let Some((previous, scene, normalized)) = &self.normalized_preview
            && previous == document
            && scene == &self.scene
        {
            return DocumentCandidate::Shared(normalized.clone());
        }
        self.performance.normalized_document_clones += 2;
        let mut candidate = document.clone();
        candidate.game.as_mut().unwrap().entry_scene = self.scene.clone();
        let candidate = Arc::new(candidate);
        self.normalized_preview = Some((document.clone(), self.scene.clone(), candidate.clone()));
        DocumentCandidate::Shared(candidate)
    }
    pub fn set_deferred_preparation(&mut self, enabled: bool) {
        if !enabled {
            self.cancel_graph_apply();
        }
        self.deferred_preparation = enabled;
    }
    /// Native Editor execution is asynchronous; headless/CLI callers opt in
    /// explicitly rather than silently changing their deterministic API.
    pub(super) fn set_frame_profiling(&mut self, enabled: bool) {
        if enabled != self.profile_frames {
            self.profile_frames = enabled;
            self.displayed_timings = None;
            self.game_frame = GameFrameCache::default();
            if self.worker.is_some() {
                self.queue_worker_command(WorkerCommand::SetFrameProfiling(enabled));
            }
        }
    }

    #[cfg(feature = "verification")]
    pub(super) fn has_displayed_play_timings(&self) -> bool {
        self.play_session
            && self.displayed_timings.as_deref().is_some_and(|timings| {
                matches!(
                    &timings.gpu,
                    Some(module_engine_core::GpuTimings::Available { .. })
                )
            })
    }

    pub fn set_background_game(&mut self, enabled: bool, context: Option<&egui::Context>) {
        self.background_game = enabled;
        if enabled {
            self.deferred_preparation = true;
        }
        if let Some(context) = context {
            self.repaint = Some(context.clone());
        }
        if enabled
            && self.worker.is_none()
            && let Some(host) = self.host.take()
        {
            self.install_worker(host);
        }
    }
    fn install_worker(&mut self, mut host: GameHost) {
        self.clear_worker();
        host.set_frame_profiling(self.profile_frames);
        if self.accepted_game_context.is_none() {
            self.accepted_game_context = Some(PreparationContext {
                root: host.root.clone(),
                backend_root: host.backend_root.clone(),
                compile_root: self.compile_root.clone(),
                kind: host.session.world_kind(),
            });
        }
        self.worker = Some(GameWorker::spawn_with_presentation_target(
            host,
            self.gpu_bridge.as_ref().map(|bridge| bridge.target()),
            self.repaint.clone().map(|ctx| {
                std::sync::Arc::new(move || ctx.request_repaint())
                    as std::sync::Arc<dyn Fn() + Send + Sync>
            }),
        ));
    }
    fn clear_worker(&mut self) {
        if let Some(worker) = self.worker.take() {
            worker.shutdown();
        }
        self.worker_snapshot = None;
        self.worker_commands.clear();
        self.worker_inputs.clear();
        self.worker_requests.clear();
        self.worker_playing = None;
        self.worker_viewport = None;
        self.worker_view_visible = false;
        self.worker_frame = None;
        self.displayed_timings = None;
        self.worker_rejected_document = None;
        self.worker_deferred_document = None;
    }
    pub fn has_game_host(&self) -> bool {
        self.host.is_some() || self.worker.is_some()
    }
    pub fn game_snapshot(&self) -> Option<&Arc<GameSnapshot>> {
        self.worker_snapshot.as_ref()
    }
    pub fn begin_ui_frame(&mut self) {
        self.requested_viewport = None;
        self.worker_view_visible = false;
        self.visible_scene_owners.clear();
    }
    pub fn mark_scene_view_visible(&mut self, owner: u64) {
        self.visible_scene_owners.insert(owner);
    }
    pub fn finish_ui_frame(&mut self) {
        for host in [&mut self.host, &mut self.preview_host]
            .into_iter()
            .flatten()
        {
            host.retain_authored_presentation_owners(&self.visible_scene_owners);
        }
        let size = self.requested_viewport.unwrap_or([0, 0]);
        if self.worker.is_some() && self.worker_viewport != Some(size) {
            self.worker_viewport = Some(size);
            self.queue_worker_command(WorkerCommand::SetViewport {
                width: size[0],
                height: size[1],
            });
        }
    }
    /// Mirrors a temporarily skipped UI simulation step without waiting for
    /// the owner. Resume is requested by the next normal tick(playing=true).
    pub fn suspend_game_execution(&mut self) {
        self.input = GameInput::default();
        self.aim_input = GameInput::default();
        self.worker_inputs.clear();
        if self.worker.is_some() && self.worker_playing != Some(false) {
            self.worker_playing = Some(false);
            self.queue_worker_command(WorkerCommand::SetPlaying(false));
        }
    }
    pub fn game_world_kind(&self) -> Option<WorldKind> {
        self.worker_snapshot
            .as_ref()
            .map(|snapshot| snapshot.world_kind)
            .or_else(|| self.host.as_ref().map(|host| host.session.world_kind()))
    }
    fn next_worker_request(&mut self, request: WorkerRequest) -> u64 {
        self.worker_request = self.worker_request.wrapping_add(1);
        self.worker_requests.insert(self.worker_request, request);
        self.worker_request
    }
    fn queue_worker_command(&mut self, command: WorkerCommand) {
        // Latest-value controls occupy at most one unsent queue slot each.
        self.worker_commands.retain(|queued| {
            !matches!(
                (&command, queued),
                (WorkerCommand::SetPlaying(_), WorkerCommand::SetPlaying(_))
                    | (
                        WorkerCommand::SetFrameProfiling(_),
                        WorkerCommand::SetFrameProfiling(_)
                    )
                    | (
                        WorkerCommand::SetViewport { .. },
                        WorkerCommand::SetViewport { .. }
                    )
                    | (
                        WorkerCommand::InvalidateContent,
                        WorkerCommand::InvalidateContent
                    )
            )
        });
        self.worker_commands.push_back(command);
        self.flush_worker_commands();
    }
    fn flush_worker_commands(&mut self) {
        let Some(worker) = &self.worker else { return };
        while let Some(command) = self.worker_commands.pop_front() {
            if let Err(command) = worker.try_command(command) {
                self.worker_commands.push_front(command);
                break;
            }
        }
        while let Some(input) = self.worker_inputs.pop_front() {
            if let Err(input) = worker.submit_input(input) {
                self.worker_inputs.push_front(input);
                break;
            }
        }
    }
    fn queue_worker_document(&mut self, document: &GraphDocument, authoring: bool) {
        if let Some(inflight) = self.worker_requests.values().find_map(|request| {
            if let WorkerRequest::Document(candidate) = request {
                Some(candidate)
            } else {
                None
            }
        }) {
            self.worker_deferred_document =
                (inflight.as_ref() != document).then(|| (Arc::new(document.clone()), authoring));
            return;
        }
        if self.worker_rejected_document.as_deref() == Some(document) {
            return;
        }
        let document = Arc::new(document.clone());
        let request = self.next_worker_request(WorkerRequest::Document(document.clone()));
        self.queue_worker_command(WorkerCommand::UpdateDocument {
            document,
            authoring,
            request,
        });
    }
    /// Only tiny owned snapshots/replies cross this boundary. In particular this
    /// never locks GameHost, Custom slots, waits for a tick or reads GPU state.
    fn poll_worker(&mut self) {
        self.flush_worker_commands();
        let Some(worker) = &mut self.worker else {
            return;
        };
        let Some(snapshot) = worker.latest() else {
            return;
        };
        if self.worker_snapshot.as_ref().is_some_and(|old| {
            old.actor_id == snapshot.actor_id && old.sequence == snapshot.sequence
        }) {
            return;
        }
        if self.worker_snapshot.as_ref().is_some_and(|previous| {
            previous.actor_id == snapshot.actor_id
                && (previous.epoch != snapshot.epoch || previous.fault.is_some())
        }) && snapshot.fault.is_none()
        {
            let _ = self.note_restart_result(Ok(()));
        }
        for reply in &snapshot.results {
            let Some(request) = self.worker_requests.remove(&reply.request) else {
                continue;
            };
            match request {
                WorkerRequest::Document(document) => match &reply.result {
                    Ok(()) => {
                        self.game_document = Some((*document).clone());
                        self.worker_rejected_document = None;
                    }
                    Err(error) => {
                        // A newer queued document owns the visible outcome.
                        if self.worker_deferred_document.is_none()
                            && !self
                                .worker_requests
                                .values()
                                .any(|request| matches!(request, WorkerRequest::Document(_)))
                        {
                            self.worker_rejected_document = Some(document);
                            self.error = Some(error.clone());
                            self.last_preparation_error = Some(error.clone());
                        }
                    }
                },
                WorkerRequest::Restart => {
                    let _ = self.note_restart_result(reply.result.clone());
                }
                WorkerRequest::Custom(id) => match &reply.result {
                    Ok(()) => {
                        let previous = self.custom_errors.remove(&id);
                        if previous.is_some() && self.error == previous {
                            self.error = None;
                        }
                        if let Some(progress) = &self.custom_activity {
                            progress.succeed("New Game Rust version applied");
                        }
                    }
                    Err(error) => {
                        self.custom_errors.insert(id, error.clone());
                        self.error = Some(error.clone());
                        if let Some(progress) = &self.custom_activity {
                            progress.fail(error.clone());
                        }
                    }
                },
            }
        }
        // Deferred GPU preparation can recover an external include without a
        // new UI command. Its accepted snapshot is the authoritative result.
        if let Some(candidate) = &self.worker_rejected_document
            && snapshot
                .accepted_document
                .execution_eq_with_registry(candidate, &self.modules)
            && snapshot.preparation_error.is_none()
        {
            self.game_document = Some((**candidate).clone());
            self.worker_rejected_document = None;
            if self.error == self.last_preparation_error {
                self.error = None;
            }
            self.last_preparation_error = None;
        }
        update_render_diagnostic(
            &mut self.error,
            &mut self.render_error,
            snapshot.render_error.clone().map_or(Ok(()), Err),
        );
        self.worker_snapshot = Some(snapshot);
        if !self
            .worker_requests
            .values()
            .any(|request| matches!(request, WorkerRequest::Document(_)))
            && let Some((document, authoring)) = self.worker_deferred_document.take()
        {
            self.queue_worker_document(&document, authoring);
        }
    }
    pub fn activity_snapshots(&self) -> Vec<ActivitySnapshot> {
        let mut activities = [
            &self.game_activity,
            &self.preview_activity,
            &self.custom_activity,
        ]
        .into_iter()
        .filter_map(|activity| activity.as_ref().map(BuildProgress::snapshot))
        .collect::<Vec<_>>();
        if let Some(graph) = &self.graph_apply {
            activities.push(graph.job.progress.snapshot());
        }
        for host in [&self.host, &self.preview_host].into_iter().flatten() {
            if let Some(activity) = host.preparation_activity() {
                activities.push(activity);
            }
        }
        if let Some(snapshot) = &self.worker_snapshot {
            activities.extend(snapshot.activity.iter().cloned());
        }
        activities
    }
    pub fn has_pending_preparation(&self) -> bool {
        self.graph_apply.is_some()
            || self.game_preparation.is_some()
            || self.preview_preparation.is_some()
            || self
                .worker_requests
                .values()
                .any(|request| matches!(request, WorkerRequest::Document(_)))
            || self.worker_snapshot.as_ref().is_some_and(|snapshot| {
                snapshot
                    .activity
                    .iter()
                    .any(|activity| activity.state == crate::activity::ActivityState::Running)
            })
            || self
                .host
                .as_ref()
                .is_some_and(GameHost::has_pending_preparation)
            || self
                .preview_host
                .as_ref()
                .is_some_and(GameHost::has_pending_preparation)
    }
    /// Called once per UI frame, including when the corresponding pane is hidden.
    pub fn poll_preparation(&mut self, document: &GraphDocument) -> Result<(), String> {
        self.poll_worker();
        if !self.deferred_preparation {
            return Ok(());
        }
        let mut first_error = self.poll_host_preparation(document, false).err();
        if self.rejected_game.as_ref().is_some_and(|(failed, _, _)| {
            !failed.execution_eq_with_registry(document, &self.modules)
        }) {
            self.rejected_game = None;
            self.rejected_game_dependencies = None;
            self.game_activity = None;
        }
        // Hidden, unopened Scene needs neither normalization nor a source clone.
        let preview_active = self.preview_preparation.is_some()
            || self.preview_host.is_some()
            || self.rejected_preview.is_some();
        let preview = if preview_active {
            self.preview_candidate(document)
        } else {
            DocumentCandidate::Borrowed(document)
        };
        if preview_active && preview.game.is_some() {
            if self
                .rejected_preview
                .as_ref()
                .is_some_and(|(failed, _, _)| {
                    !failed.execution_eq_with_registry(&preview, &self.modules)
                })
            {
                self.rejected_preview = None;
                self.rejected_preview_dependencies = None;
                self.preview_activity = None;
            }
            if let Err(error) = self.poll_host_preparation(&preview, true) {
                first_error.get_or_insert(error);
            }
        }
        if self.game_preparation.is_none()
            && let Some(host) = &mut self.host
            && let Err(error) = host.poll_preparation(document)
        {
            first_error.get_or_insert(error);
        }
        if self.preview_preparation.is_none()
            && let Some(host) = &mut self.preview_host
            && let Err(error) = host.poll_preparation(&preview)
        {
            first_error.get_or_insert(error);
        }
        if let Some(error) = first_error {
            self.error = Some(error.clone());
            self.last_preparation_error = Some(error.clone());
            Err(error)
        } else {
            let failed = [&self.game_activity, &self.preview_activity]
                .into_iter()
                .filter_map(|activity| activity.as_ref())
                .any(|activity| {
                    activity.snapshot().state == crate::activity::ActivityState::Failed
                })
                || [&self.host, &self.preview_host]
                    .into_iter()
                    .flatten()
                    .filter_map(GameHost::preparation_activity)
                    .any(|activity| activity.state == crate::activity::ActivityState::Failed)
                || self
                    .worker_snapshot
                    .as_ref()
                    .is_some_and(|snapshot| snapshot.preparation_error.is_some());
            if !failed
                && let Some(error) = self.last_preparation_error.take()
                && self.error.as_ref() == Some(&error)
            {
                self.error = None;
            }
            Ok(())
        }
    }
    pub fn sync_graphics(&mut self, document: &GraphDocument) -> Result<(), String> {
        if self.worker.is_some() {
            if self
                .worker
                .as_ref()
                .is_some_and(|worker| !worker.is_alive())
            {
                return Err("Game executor exited; press Stop and start Play again".into());
            }
            if self.game_preparation.is_none()
                && (self
                    .worker_requests
                    .values()
                    .any(|request| matches!(request, WorkerRequest::Document(_)))
                    || self
                        .game_document
                        .as_ref()
                        .is_some_and(|accepted| accepted != document))
                && (self.play_session
                    || self.game_document.as_ref().is_some_and(|accepted| {
                        accepted.execution_eq_with_registry(document, &self.modules)
                            || game_host::graphics_only_change(&self.modules, accepted, document)
                    }))
            {
                self.queue_worker_document(document, false);
            }
            return Ok(());
        }
        if self.deferred_preparation {
            if self.game_preparation.is_some() {
                return Ok(());
            }
            // A graphics sync must never acknowledge a newly authored scene
            // before ensure has installed its separate source-world copy.
            if !self.play_session
                && self.game_document.as_ref().is_none_or(|accepted| {
                    !accepted.execution_eq_with_registry(document, &self.modules)
                        && !game_host::graphics_only_change(&self.modules, accepted, document)
                })
            {
                return Ok(());
            }
            if let Some(host) = &mut self.host {
                host.sync_document_deferred(document)?;
            }
        } else if let Some(host) = &mut self.host {
            host.sync_document(document)?;
        }
        Ok(())
    }
    fn poll_host_preparation(
        &mut self,
        document: &GraphDocument,
        preview: bool,
    ) -> Result<(), String> {
        let slot = if preview {
            &mut self.preview_preparation
        } else {
            &mut self.game_preparation
        };
        let Some(job) = slot.as_ref() else {
            return Ok(());
        };
        let result = match job.receiver.try_recv() {
            Ok(result) => result,
            Err(mpsc::TryRecvError::Empty) => return Ok(()),
            Err(mpsc::TryRecvError::Disconnected) => {
                Err("Game / Scene preparation thread ended without a result".into())
            }
        };
        let job = slot.take().unwrap();
        let current_context = if preview {
            &self.preview_context
        } else {
            &self.game_context
        };
        // The request already resolved the provider in the selected Engine.
        // Its execution document and Engine context own the completion.
        if current_context.as_ref() != Some(&job.context)
            || !job
                .document
                .execution_eq_with_registry(document, &self.modules)
        {
            job.progress
                .succeed("Request superseded by a new configuration; previous result preserved");
            retire_in_background(result);
            return Ok(());
        }
        match result {
            Ok(mut host) => {
                // Metadata may have moved while its execution stayed the same.
                if let Err(error) = host.sync_document(document) {
                    job.progress.fail(error.clone());
                    retire_in_background(host);
                    return Err(error);
                }
                host.set_services_enabled(!preview);
                if !preview {
                    Self::frame_game_start(&mut host);
                }
                let old = if preview {
                    self.preview_document = Some(host.shared_document());
                    self.accepted_preview_context = Some(job.context.clone());
                    self.rejected_preview = None;
                    self.rejected_preview_dependencies = None;
                    self.preview_host.replace(host)
                } else {
                    self.game_document = Some(document.clone());
                    self.accepted_game_context = Some(job.context.clone());
                    self.rejected_game = None;
                    self.rejected_game_dependencies = None;
                    if self.background_game {
                        self.install_worker(host);
                        self.host.take()
                    } else {
                        self.host.replace(host)
                    }
                };
                if let Some(mut old) = old {
                    old.services.stop();
                    retire_in_background(old);
                }
                job.progress
                    .succeed(if preview { "Scene ready" } else { "Game ready" });
                self.error = None;
                Ok(())
            }
            Err(error) => {
                job.progress.fail(error.clone());
                let dependencies = job.dependencies.clone();
                let failed = Some((document.clone(), job.context.clone(), error.clone()));
                if preview {
                    self.rejected_preview = failed;
                    self.rejected_preview_dependencies = Some(dependencies);
                } else {
                    self.rejected_game = failed;
                    self.rejected_game_dependencies = Some(dependencies);
                }
                self.error = Some(error.clone());
                Err(error)
            }
        }
    }
    fn request_host_preparation(
        &mut self,
        document: &GraphDocument,
        root: &Path,
        compile_root: Option<&Path>,
        kind: WorldKind,
        preview: bool,
    ) -> Result<(), String> {
        let context = self.preparation_context(root, compile_root, kind)?;
        let failed = if preview {
            &self.rejected_preview
        } else {
            &self.rejected_game
        };
        if let Some((failed, failed_context, error)) = failed
            && failed_context == &context
            && failed.execution_eq_with_registry(document, &self.modules)
            && !(if preview {
                &mut self.rejected_preview_dependencies
            } else {
                &mut self.rejected_game_dependencies
            })
            .as_mut()
            .is_some_and(|watch| watch.changed(document, &context.backend_root))
        {
            return Err(error.clone());
        }
        if (preview && self.preview_preparation.is_some())
            || (!preview && self.game_preparation.is_some())
        {
            return Ok(());
        }
        if let Some(host) = if preview {
            &mut self.preview_host
        } else {
            &mut self.host
        } {
            host.cancel_preparation();
        }
        let progress = BuildProgress::new(if preview {
            "Preparing Scene"
        } else {
            "Preparing Game"
        });
        let job = self.prepare_host_job(document.clone(), context, progress.clone());
        if preview {
            self.preview_preparation = Some(job);
            self.preview_activity = Some(progress);
            self.rejected_preview = None;
            self.rejected_preview_dependencies = None;
        } else {
            self.game_preparation = Some(job);
            self.game_activity = Some(progress);
            self.rejected_game = None;
            self.rejected_game_dependencies = None;
            self.suspend_game_execution();
        }
        Ok(())
    }

    fn prepare_host_job(
        &self,
        candidate: GraphDocument,
        context: PreparationContext,
        progress: BuildProgress,
    ) -> HostPreparation {
        let kind = context.kind;
        let root = context.root.clone();
        let compile = context.compile_root.clone();
        let backend = context.backend_root.clone();
        let worker_document = candidate.clone();
        let worker_progress = progress.clone();
        let programs = self.programs.clone();
        let dependencies = game_host::ShaderDependencyWatch::new(&candidate, &context.backend_root);
        let presentation_target = self.gpu_bridge.as_ref().map(|bridge| bridge.target());
        let (receiver, job) = module_engine_script::spawn_job(move |cancelled| {
            crate::game_host::new_at_with_controls(
                worker_document,
                &root,
                &backend,
                compile.as_deref(),
                kind,
                game_host::PreparationControls {
                    progress: Some(&worker_progress),
                    cancelled,
                    programs,
                },
            )
            .and_then(|mut host| {
                worker_progress.stage("Preparing GPU window presentation");
                host.set_presentation_target(presentation_target)?;
                host.set_services_enabled(false);
                Ok(host)
            })
        });
        HostPreparation {
            document: candidate,
            context,
            receiver,
            progress,
            dependencies,
            _job: Some(job),
        }
    }
    fn ensure_deferred(
        &mut self,
        document: &GraphDocument,
        root: &Path,
        compile_root: Option<&Path>,
        kind: WorldKind,
        preview: bool,
    ) -> Result<(), String> {
        let context = self.preparation_context(root, compile_root, kind)?;
        if preview {
            self.preview_context = Some(context.clone());
        } else {
            self.game_context = Some(context.clone());
        }
        if preview {
            let game = document.game.as_ref().ok_or("No authored game project")?;
            self.normalize_selection(game);
        }
        let candidate = if preview {
            self.preview_candidate(document)
        } else {
            DocumentCandidate::Borrowed(document)
        };
        self.poll_host_preparation(&candidate, preview)?;
        if if preview {
            self.preview_preparation.is_some()
        } else {
            self.game_preparation.is_some()
        } {
            return Ok(());
        }
        if !preview && self.worker.is_some() {
            if self.accepted_game_context.as_ref() != Some(&context) {
                return self.request_host_preparation(&candidate, root, compile_root, kind, false);
            }
            if self.game_document.as_ref() == Some(candidate.as_ref()) {
                if self
                    .worker_requests
                    .values()
                    .any(|request| matches!(request, WorkerRequest::Document(_)))
                    || self.worker_rejected_document.is_some()
                {
                    self.queue_worker_document(&candidate, false);
                }
                return Ok(());
            }
            let structure_changed = self.game_document.as_ref().is_some_and(|previous| {
                !game_host::engine_structure_eq(&self.modules, &previous.root, &candidate.root)
                    || previous.game.as_ref().map(|game| &game.execution)
                        != candidate.game.as_ref().map(|game| &game.execution)
            });
            if structure_changed {
                return self.request_host_preparation(&candidate, root, compile_root, kind, false);
            }
            if !self.play_session {
                let authoring = self.game_document.as_ref().is_some_and(|previous| {
                    !previous.execution_eq_with_registry(&candidate, &self.modules)
                        && !game_host::graphics_only_change(&self.modules, previous, &candidate)
                });
                self.queue_worker_document(&candidate, authoring);
            }
            return Ok(());
        }
        let baseline = if preview {
            self.preview_document.as_deref()
        } else {
            self.game_document.as_ref()
        };
        let host = if preview {
            &mut self.preview_host
        } else {
            &mut self.host
        };
        if let Some(host) = host {
            let accepted_context = if preview {
                &mut self.accepted_preview_context
            } else {
                &mut self.accepted_game_context
            };
            if accepted_context.is_none()
                && host.root == context.root
                && host.backend_root == context.backend_root
            {
                *accepted_context = Some(context.clone());
            }
            if accepted_context.as_ref() != Some(&context) {
                return self.request_host_preparation(
                    &candidate,
                    root,
                    compile_root,
                    kind,
                    preview,
                );
            }
            if baseline == Some(candidate.as_ref()) && host.session.world_kind() == kind {
                return Ok(());
            }
            if !preview && self.play_session {
                if baseline.is_some_and(|previous| {
                    host.session.world_kind() != kind
                        || !game_host::engine_structure_eq(
                            &self.modules,
                            &previous.root,
                            &candidate.root,
                        )
                        || previous.game.as_ref().map(|game| &game.execution)
                            != candidate.game.as_ref().map(|game| &game.execution)
                }) {
                    return self.request_host_preparation(
                        &candidate,
                        root,
                        compile_root,
                        kind,
                        preview,
                    );
                }
                return Ok(());
            }
            host.poll_preparation(&candidate)?;
            if host.session.world_kind() == kind
                && let Some(previous) = baseline
            {
                if previous == candidate.as_ref() {
                    return Ok(());
                }
                if previous.execution_eq_with_registry(&candidate, &self.modules) {
                    host.sync_document(&candidate)?;
                } else if game_host::graphics_only_change(&self.modules, previous, &candidate) {
                    host.sync_document_deferred(&candidate)?;
                    if !host
                        .accepted_document()
                        .execution_eq_with_registry(&candidate, &self.modules)
                    {
                        return Ok(());
                    }
                } else {
                    if Self::author_structure_changed(previous, &candidate, &self.modules) {
                        return self.request_host_preparation(
                            &candidate,
                            root,
                            compile_root,
                            kind,
                            preview,
                        );
                    }
                    host.refresh_author_preview(&candidate)?;
                    if !preview {
                        Self::frame_game_start(host);
                    }
                }
                if preview {
                    self.preview_document = Some(host.shared_document());
                } else {
                    self.game_document = Some(candidate.into_owned());
                }
                return Ok(());
            }
        }
        self.request_host_preparation(&candidate, root, compile_root, kind, preview)
    }
    fn preparation_context(
        &mut self,
        root: &Path,
        compile: Option<&Path>,
        kind: WorldKind,
    ) -> Result<PreparationContext, String> {
        if let Some((path, compiler, backend, world, context)) = &self.resolved_context
            && path == root
            && compiler.as_deref() == compile
            && backend == &self.backend_root
            && *world == kind
        {
            return Ok(context.clone());
        }
        self.performance.context_resolutions += 1;
        let requested_root = root.to_path_buf();
        let root = root.canonicalize().map_err(|error| error.to_string())?;
        let backend_root = self
            .backend_root
            .clone()
            .map(Ok)
            .unwrap_or_else(|| game_host::backend_root_for(&root, compile))?
            .canonicalize()
            .map_err(|error| error.to_string())?;
        let context = PreparationContext {
            root,
            backend_root,
            compile_root: compile.map(Path::to_path_buf),
            kind,
        };
        self.resolved_context = Some((
            requested_root,
            compile.map(Path::to_path_buf),
            self.backend_root.clone(),
            kind,
            context.clone(),
        ));
        Ok(context)
    }
    /// The installed Engine supplies GPU tools; author assets live beside the JSON.
    pub fn set_engine_context(&mut self, compile_root: Option<&Path>, backend_root: &Path) {
        if self.compile_root.as_deref() != compile_root
            || self.backend_root.as_deref() != Some(backend_root)
        {
            self.cancel_graph_apply();
            for slot in [&mut self.game_preparation, &mut self.preview_preparation] {
                if let Some(job) = slot.take() {
                    job.progress
                        .succeed("Engine context changed; request superseded");
                    job.retire();
                }
            }
            for host in [&mut self.host, &mut self.preview_host]
                .into_iter()
                .flatten()
            {
                host.cancel_preparation();
            }
            self.game_context = None;
            self.preview_context = None;
            self.rejected_game = None;
            self.rejected_preview = None;
            self.rejected_game_dependencies = None;
            self.rejected_preview_dependencies = None;
            self.resolved_context = None;
        }
        self.compile_root = compile_root.map(Path::to_path_buf);
        self.backend_root = Some(backend_root.to_path_buf());
    }
    fn has_unloaded_graph_text(&self) -> bool {
        self.graph_text_dirty || self.params_dirty
    }

    /// Pending execution edits stay local until explicitly applied.
    pub fn has_graph_draft(&self) -> bool {
        self.graph_request.is_some()
            || self.graph_apply.is_some()
            || self.has_unloaded_graph_text()
            || self
                .graph_draft
                .as_ref()
                .zip(self.graph_base.as_ref())
                .is_some_and(|(draft, base)| draft != base)
    }
    #[cfg(test)]
    pub(crate) fn inspector_inputs_for_test(
        &mut self,
    ) -> (&mut BTreeMap<String, Value>, &mut String) {
        (&mut self.component_drafts, &mut self.advanced)
    }

    #[cfg(feature = "verification")]
    pub fn inspector_raw_text(&self) -> &str {
        &self.advanced
    }

    pub fn has_inspector_drafts(&self) -> bool {
        !self.template_drafts.is_empty()
            || self
                .inspector_drafts
                .has_drafts(&self.component_drafts, &self.advanced)
    }
    pub fn discard_inspector_drafts(&mut self) {
        self.inspector_drafts.clear();
        self.component_drafts.clear();
        self.template_drafts.clear();
    }
    pub(super) fn reconcile_template_drafts(&mut self, game: Option<&GameProject>) {
        self.template_drafts.retain(|name, draft| {
            game.and_then(|game| game.prefabs.get(name)) != Some(&draft.value)
        });
    }
    pub fn discard_graph_draft(&mut self) {
        self.cancel_graph_apply();
        self.graph_draft = None;
        self.graph_base = None;
        self.graph_text_dirty = false;
        self.graph_text.clear();
        self.params_id = None;
        self.params_dirty = false;
        self.params.clear();
    }
    pub fn invalidate_assets(&mut self) {
        if let Some((_, content)) = &mut self.animation_models {
            content.invalidate();
        }
        self.invalidate_preview_assets();
        if !self.play_session && self.worker.is_some() {
            self.queue_worker_command(WorkerCommand::InvalidateContent);
        }
        if !self.play_session
            && let Some(host) = &mut self.host
        {
            host.invalidate_content();
        }
    }
    pub fn stop(&mut self) {
        self.cancel_graph_apply();
        self.clear_worker();
        if let Some(job) = self.game_preparation.take() {
            job.progress.succeed("Preparation cancelled after Stop");
            job.retire();
        }
        if self.deferred_preparation {
            if let Some(mut host) = self.host.take() {
                host.services.stop();
                host.cancel_preparation();
                retire_in_background(host);
            }
        } else {
            self.host = None;
        }
        self.rejected_game = None;
        self.rejected_game_dependencies = None;
        self.game_context = None;
        self.accepted_game_context = None;
        self.game_document = None;
        self.input = GameInput::default();
        self.aim_input = GameInput::default();
        self.texture = None;
        self.gpu_texture = Default::default();
        self.displayed_camera = None;
        self.displayed_settings.clear();
        self.game_frame = GameFrameCache::default();
        update_render_diagnostic(&mut self.error, &mut self.render_error, Ok(()));
        self.play_session = false;
        self.cancel_pending_custom();
        self.pending_worker_epoch = None;
        self.custom_errors.clear();
        self.restart_error = None;
        self.restart_recovered = false;
        if let Some(progress) = &self.custom_activity {
            progress.succeed("Compilation cancelled after Stop; version not applied");
        }
        self.rejected = None;
    }
    pub fn ensure(
        &mut self,
        document: &GraphDocument,
        root: &Path,
        compile_root: Option<&Path>,
        kind: WorldKind,
    ) -> Result<(), String> {
        self.compile_root = compile_root.map(Path::to_path_buf);
        if self.deferred_preparation {
            let result = self.ensure_deferred(document, root, compile_root, kind, false);
            if let Err(error) = &result {
                self.last_preparation_error = Some(error.clone());
            }
            return result;
        }
        if let Some(host) = &mut self.host {
            // Pause retains the running copy. Only Stop returns to authoring.
            if self.play_session || self.game_document.as_ref() == Some(document) {
                return Ok(());
            }
            if host.session.world_kind() == kind
                && self.game_document.as_ref().is_some_and(|previous| {
                    previous.execution_eq_with_registry(document, &self.modules)
                })
            {
                host.sync_document(document)?;
                self.game_document = Some(document.clone());
                return Ok(());
            }
            let structure_changed = host.session.world_kind() != kind
                || self.game_document.as_ref().is_some_and(|previous| {
                    !previous
                        .root
                        .execution_eq_with_registry(&document.root, &self.modules)
                        || previous.shader_sources != document.shader_sources
                        || previous.game.as_ref().map(|game| &game.execution)
                            != document.game.as_ref().map(|game| &game.execution)
                });
            if !structure_changed {
                match host.refresh_author_preview(document) {
                    Ok(()) => {
                        Self::frame_game_start(host);
                        self.game_document = Some(document.clone());
                        return Ok(());
                    }
                    Err(error) if error.contains("rebuild") => {}
                    Err(error) => return Err(error),
                }
            }
        }
        let candidate = document.clone();
        if candidate.game.is_none() {
            return Err("No game project".into());
        }
        let backend = self
            .backend_root
            .clone()
            .map(Ok)
            .unwrap_or_else(|| game_host::backend_root_for(root, compile_root))?;
        let mut host = crate::game_host::new_at_with_store(
            candidate.clone(),
            root,
            &backend,
            compile_root,
            kind,
            self.programs.clone(),
        )?;
        Self::frame_game_start(&mut host);
        self.host = Some(host);
        self.game_document = Some(candidate);
        Ok(())
    }
    /// Follow the installed presentation target while retaining Game's orbit.
    fn frame_game_start(host: &mut GameHost) {
        if let Some(target) = host.frame_target() {
            host.camera.target = target;
        }
    }
    /// Compile edited source in the background; current instances keep running.
    pub fn request_custom(&mut self, id: &str, source: &str, compile_root: &Path) {
        if self.pending.is_some()
            || self
                .worker_requests
                .values()
                .any(|request| matches!(request, WorkerRequest::Custom(_)))
        {
            self.error = Some("A Custom compilation is already running".into());
            return;
        }
        let runtimes = match module_engine_player::script_runtime_registry() {
            Ok(runtimes) => runtimes,
            Err(error) => {
                self.error = Some(error);
                return;
            }
        };
        self.rejected = None;
        self.pending_worker_epoch = self
            .worker_snapshot
            .as_ref()
            .map(|snapshot| (snapshot.actor_id, snapshot.epoch));
        self.custom_errors.remove(id);
        let root = compile_root.to_path_buf();
        let source = source.to_owned();
        let progress = BuildProgress::new(format!("Rust Custom {id}"));
        let worker_progress = progress.clone();
        let programs = self.programs.clone();
        let (receive, job) = module_engine_script::spawn_job(move |cancelled| {
            worker_progress.stage("Validating and preparing Rust; current version keeps running");
            runtimes.resolve()?.prepare(ScriptInput::Authored {
                sdk: &root,
                source: &source,
                programs: Some(&programs),
                cancelled,
            })
        });
        self.pending = Some((id.into(), receive));
        self.pending_job = Some(job);
        self.custom_activity = Some(progress);
    }
    pub fn tick(&mut self, dt: f64, playing: bool) -> Result<(), String> {
        // Pause discards only input the owner has not accepted. Accepted edge
        // packets retain the actor's commit/ack contract until Restart/Stop.
        if !playing {
            self.worker_inputs.clear();
        }
        self.poll_worker();
        // Each viewport contributes to one UI frame. Consuming the full input
        // prevents hidden panes or a newly focused code editor retaining WASD.
        let input = std::mem::take(&mut self.input);
        if input.restart && !playing && self.has_game_host() {
            self.restart_game()?;
        }
        let waiting_for_host = self.deferred_preparation && self.game_preparation.is_some();
        if playing
            && waiting_for_host
            && let Some(job) = &self.game_preparation
        {
            job.progress
                .stage("Recreating the executor; Play is waiting for readiness");
        }
        if playing && !waiting_for_host {
            self.play_session = true;
        }
        if let Some((id, receiver)) = &self.pending {
            match receiver.try_recv() {
                Ok(result) => {
                    let id = id.clone();
                    self.pending_job.take();
                    self.pending = None;
                    match result {
                        Ok(candidate) => {
                            if self.worker.is_some() {
                                let current = self
                                    .worker_snapshot
                                    .as_ref()
                                    .map(|snapshot| (snapshot.actor_id, snapshot.epoch));
                                if let (Some((actor, epoch)), Some((current_actor, _))) =
                                    (self.pending_worker_epoch.take(), current)
                                    && actor == current_actor
                                {
                                    let request =
                                        self.next_worker_request(WorkerRequest::Custom(id.clone()));
                                    self.queue_worker_command(WorkerCommand::ApplyCustom {
                                        id,
                                        candidate: Box::new(candidate),
                                        mode: CustomApplyMode::Compatible,
                                        request,
                                        epoch,
                                    });
                                    if let Some(progress) = &self.custom_activity {
                                        progress.stage("Waiting to apply between game ticks");
                                    }
                                } else {
                                    let error = "Game was replaced after compilation started; apply Rust again".to_owned();
                                    self.custom_errors.insert(id, error.clone());
                                    self.error = Some(error.clone());
                                    if let Some(progress) = &self.custom_activity {
                                        progress.fail(error);
                                    }
                                }
                            } else if let Some(host) = &mut self.host {
                                match host.apply_candidate(&id, candidate.clone(), false) {
                                    Ok(()) => {
                                        self.custom_errors.remove(&id);
                                        self.error = None;
                                        self.rejected = None;
                                        if let Some(progress) = &self.custom_activity {
                                            progress.succeed("New Rust version applied");
                                        }
                                    }
                                    Err(e) => {
                                        self.custom_errors.insert(id.clone(), e.clone());
                                        if let Some(progress) = &self.custom_activity {
                                            progress.fail(e.clone());
                                        }
                                        self.error = Some(e);
                                        self.rejected = Some((id, candidate));
                                    }
                                }
                            } else {
                                let error =
                                    "Game is not open; open Game and apply Rust again".to_owned();
                                if let Some(progress) = &self.custom_activity {
                                    progress.fail(error.clone());
                                }
                                self.custom_errors.insert(id, error.clone());
                                self.error = Some(error);
                            }
                        }
                        Err(e) => {
                            self.custom_errors.insert(id, e.clone());
                            if let Some(progress) = &self.custom_activity {
                                progress.fail(e.clone());
                            }
                            self.error = Some(e);
                        }
                    }
                }
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.custom_errors.insert(
                        id.clone(),
                        "Rust compilation thread ended without a result".into(),
                    );
                    self.pending_job.take();
                    self.pending = None;
                    self.error = Some("Rust compilation thread ended without a result".into());
                    if let Some(progress) = &self.custom_activity {
                        progress.fail("Rust compilation thread ended without a result");
                    }
                }
                Err(mpsc::TryRecvError::Empty) => {}
            }
        }
        if self.worker.is_some() {
            if self
                .worker
                .as_ref()
                .is_some_and(|worker| !worker.is_alive())
            {
                return Err("Game executor exited; press Stop and start Play again".into());
            }
            let active_playing = playing && !waiting_for_host;
            if self.worker_playing != Some(active_playing) {
                self.worker_playing = Some(active_playing);
                self.queue_worker_command(WorkerCommand::SetPlaying(active_playing));
            }
            // Retain every pressed edge until the actor accepts its packet;
            // held movement is coalesced by the worker independently.
            if active_playing {
                let pressed = !input.actions.is_empty() || input.restart;
                if input.restart {
                    self.worker_inputs.clear();
                    self.worker_inputs.push_front(input);
                } else if !pressed
                    && self
                        .worker_inputs
                        .back()
                        .is_some_and(|queued| queued.actions.is_empty() && !queued.restart)
                {
                    *self.worker_inputs.back_mut().unwrap() = input;
                } else if self.worker_inputs.len() < 128 {
                    self.worker_inputs.push_back(input);
                } else {
                    self.queue_worker_command(WorkerCommand::SetPlaying(false));
                    self.worker_playing = Some(false);
                    return Err("Game input queue is full; Play is paused. Wait for processing and try again".into());
                }
                self.flush_worker_commands();
            }
            if let Some(snapshot) = &self.worker_snapshot {
                if let Some(error) = &snapshot.fault {
                    return Err(error.clone());
                }
                if let Some(error) = &snapshot.preparation_error {
                    self.last_preparation_error = Some(error.clone());
                    self.error = Some(error.clone());
                }
            }
            return Ok(());
        }
        if playing
            && !waiting_for_host
            && let Some(host) = &mut self.host
        {
            host.step(dt, &input)?;
            if input.restart {
                self.note_restart_result(Ok(()))?;
            }
        }
        Ok(())
    }
    pub fn take_restart_recovered(&mut self) -> bool {
        std::mem::take(&mut self.restart_recovered)
    }
    fn note_restart_result(&mut self, result: Result<(), String>) -> Result<(), String> {
        match &result {
            Ok(()) => {
                if self
                    .restart_error
                    .as_ref()
                    .is_some_and(|error| self.error.as_ref() == Some(error))
                {
                    self.error = None;
                }
                self.restart_error = None;
                self.restart_recovered = true;
                self.game_frame = GameFrameCache::default();
            }
            Err(error) => {
                self.error = Some(error.clone());
                self.restart_error = Some(error.clone());
            }
        }
        result
    }
    pub fn restart_game(&mut self) -> Result<(), String> {
        if self.worker.is_some() {
            self.worker_inputs.clear();
            self.input = GameInput::default();
            self.aim_input = GameInput::default();
            if !self
                .worker_requests
                .values()
                .any(|request| matches!(request, WorkerRequest::Restart))
            {
                let request = self.next_worker_request(WorkerRequest::Restart);
                self.queue_worker_command(WorkerCommand::Restart { request });
            }
            return Ok(());
        }
        let result = self
            .host
            .as_mut()
            .ok_or("Game is not ready yet".to_owned())
            .and_then(GameHost::restart);
        self.note_restart_result(result)
    }
    pub fn selected(&self) -> Option<u64> {
        self.selected
    }
    pub fn select(&mut self, id: Option<u64>) {
        if self.selected != id {
            self.selected = id;
        }
    }
    pub fn is_play_session(&self) -> bool {
        self.play_session
    }
    pub fn normalize_selection(&mut self, game: &GameProject) {
        if !game.scenes.contains_key(&self.scene) {
            self.scene = game.entry_scene.clone();
            self.select(None);
        }
        if self.selected.is_some_and(|id| {
            !game.scenes[&self.scene]
                .objects
                .iter()
                .any(|o| o.object.id == id)
        }) {
            self.select(None);
        }
    }
    pub fn invalidate_preview_assets(&mut self) {
        self.cancel_graph_apply();
        self.preview_document = None;
        if let Some(host) = &mut self.preview_host {
            host.invalidate_content();
        }
        self.texture = None;
        self.gpu_texture = Default::default();
        self.displayed_camera = None;
        self.displayed_settings.clear();
        self.game_frame = GameFrameCache::default();
    }
    // A legacy constructor can replace the requested world provider. Retain
    // the exact authoring input for change detection if they differ.
    fn initial_preview_document(host: &GameHost, source: GraphDocument) -> Arc<GraphDocument> {
        if host.accepted_document() == &source {
            host.shared_document()
        } else {
            Arc::new(source)
        }
    }
    pub fn ensure_preview(
        &mut self,
        document: &GraphDocument,
        root: &Path,
        compile_root: Option<&Path>,
        kind: WorldKind,
    ) -> Result<(), String> {
        if self.deferred_preparation {
            let result = self.ensure_deferred(document, root, compile_root, kind, true);
            if let Err(error) = &result {
                self.last_preparation_error = Some(error.clone());
            }
            return result;
        }
        let game = document.game.as_ref().ok_or("No authored game project")?;
        self.normalize_selection(game);
        let candidate = self.preview_candidate(document);
        if self.preview_document.as_deref() == Some(candidate.as_ref())
            && self.preview_host.is_some()
        {
            return Ok(());
        }
        if let Some(host) = &mut self.preview_host {
            match host.refresh_author_preview(&candidate) {
                Ok(()) => {
                    self.preview_document = Some(host.shared_document());
                    return Ok(());
                }
                Err(error) if host.session.world_kind() == kind && !error.contains("rebuild") => {
                    return Err(error);
                }
                Err(_) => {}
            }
        }
        let backend = self
            .backend_root
            .clone()
            .map(Ok)
            .unwrap_or_else(|| game_host::backend_root_for(root, compile_root))?;
        let candidate = candidate.into_owned();
        let mut host = crate::game_host::new_at_with_store(
            candidate.clone(),
            root,
            &backend,
            compile_root,
            kind,
            self.programs.clone(),
        )?;
        host.set_services_enabled(false);
        self.preview_document = Some(Self::initial_preview_document(&host, candidate));
        self.preview_host = Some(host);
        Ok(())
    }
    fn author_structure_changed(
        previous: &GraphDocument,
        next: &GraphDocument,
        modules: &ModuleRegistry,
    ) -> bool {
        !previous
            .root
            .execution_eq_with_registry(&next.root, modules)
            || previous.shader_sources != next.shader_sources
            || previous.game.as_ref().map(|game| &game.execution)
                != next.game.as_ref().map(|game| &game.execution)
    }

    /// Use the live Scene, including a hidden one. A missing Scene needs no rebuild.
    pub(crate) fn preview_needs_rebuild(&self, document: &GraphDocument) -> bool {
        self.preview_host.as_ref().is_some_and(|host| {
            Self::author_structure_changed(host.accepted_document(), document, &self.modules)
        })
    }

    pub(crate) fn preparing_scene(&self) -> bool {
        self.preview_preparation.is_some()
    }

    pub(crate) fn preparing_graph(&self) -> bool {
        self.graph_apply.is_some() || self.graph_request.is_some()
    }

    /// Explicit retry from Engine Overview. Prepare the accepted authored document,
    /// never the pending library change. Polling still checks the Scene and context.
    pub(crate) fn rebuild_author_preview(
        &mut self,
        document: &GraphDocument,
        root: &Path,
        compile: Option<&Path>,
        kind: WorldKind,
    ) -> Result<(), String> {
        if self.play_session || self.has_graph_draft() || self.preparing_scene() {
            return Err("Finish the graph edit and stop Play before rebuilding the preview".into());
        }
        if !self.deferred_preparation {
            return self.ensure_preview(document, root, compile, kind);
        }
        self.normalize_selection(document.game.as_ref().ok_or("No authored game project")?);
        let context = self.preparation_context(root, compile, kind)?;
        self.preview_context = Some(context);
        self.rejected_preview = None;
        self.rejected_preview_dependencies = None;
        let preview = self.preview_candidate(document);
        self.request_host_preparation(&preview, root, compile, kind, true)
    }

    pub fn accept_author_candidate(&mut self, document: &GraphDocument) -> Result<(), String> {
        if self.play_session {
            return Err("Stop Play before changing authored scenes".into());
        }
        self.restore_author_candidate(document)
    }
    /// Cancellation restores only the author's preview while its Play copy stays independent.
    pub fn restore_author_candidate(&mut self, document: &GraphDocument) -> Result<(), String> {
        let game = document.game.as_ref().ok_or("No authored game project")?;
        self.normalize_selection(game);
        if self.preview_host.is_none() {
            return Ok(());
        }
        let candidate = self.preview_candidate(document);
        if let Some(host) = &mut self.preview_host {
            host.refresh_author_preview(&candidate)?;
            self.preview_document = Some(host.shared_document());
        }
        Ok(())
    }

    /// The document has already rolled back. Do not keep the cancelled pose
    /// available for picking when its replacement cannot be prepared.
    pub fn refresh_cancelled_preview(&mut self, document: &GraphDocument) -> Result<(), String> {
        if let Err(error) = self.restore_author_candidate(document) {
            if let Some(job) = self.preview_preparation.take() {
                job.progress
                    .succeed("Scene preparation superseded by gesture cancellation");
                job.retire();
            }
            if let Some(mut host) = self.preview_host.take() {
                host.services.stop();
                host.cancel_preparation();
                if self.deferred_preparation {
                    retire_in_background(host);
                }
            }
            self.preview_document = None;
            self.accepted_preview_context = None;
            self.rejected_preview = None;
            self.rejected_preview_dependencies = None;
            let message =
                format!("Scene gesture cancelled. Preview could not be restored: {error}");
            self.error = Some(message.clone());
            return Err(message);
        }
        Ok(())
    }
    /// Stopped Game displays authored geometry; Play/Pause retain the source HUD.
    pub fn scene_ui(
        &mut self,
        ui: &mut egui::Ui,
        document: &mut GraphDocument,
        root: &Path,
        compile_root: Option<&Path>,
        kind: WorldKind,
        playing: &mut bool,
    ) -> bool {
        if document.game.is_none() {
            ui.label("Open or create a game project through File.");
            return false;
        }
        let mut profile_frames = self.profile_frames;
        ui.horizontal_wrapped(|ui| {
            ui.label(if self.play_session {
                if *playing { "Playing" } else { "Paused" }
            } else {
                "Authored preview"
            });
            ui.label("Click the viewport to focus game controls");
            ui.checkbox(&mut profile_frames, "Frame timings")
                .on_hover_text("Show CPU and GPU timings for the displayed Game frame");
        });
        self.set_frame_profiling(profile_frames);
        if let Err(error) = self.ensure(document, root, compile_root, kind) {
            self.error = Some(error);
        }
        if let Some(error) = &self.error {
            ui.colored_label(Color32::LIGHT_RED, error);
        }
        if self.worker.is_some() {
            self.worker_scene_ui(ui, *playing);
            return false;
        }
        if let Some(host) = &mut self.host {
            host.set_frame_profiling(self.profile_frames);
            let size = ui.available_size().max(Vec2::splat(1.));
            let (rect, response) =
                crate::app::editor_ui::image_area(ui, size, egui::Sense::click());
            let aim = if self.play_session {
                player::preview_aim_for(
                    host.presentation_id(),
                    host.session.state(),
                    &self.aim_input,
                    *playing
                        && response.hovered()
                        && ui.input(|i| i.focused)
                        && (!ui.ctx().egui_wants_keyboard_input() || response.has_focus()),
                    false,
                )
            } else {
                None
            };
            if rect.width() > 2. && rect.height() > 2. {
                let physical = rect.size() * ui.ctx().pixels_per_point();
                let width = physical.x.round().max(1.) as usize;
                let height = physical.y.round().max(1.) as usize;
                let key = GameFrameKey {
                    revision: host.presentation_revision(),
                    camera: host.camera,
                    size: [width, height],
                    tick: host.session.state().tick,
                    time: host.session.state().time,
                };
                let now = ui.input(|input| input.time);
                if host.has_pending_presentation()
                    || host.has_ready_authored_presentation()
                    || self.game_frame.should_render(
                        key,
                        ui.ctx().cumulative_frame_nr(),
                        now,
                        *playing,
                    )
                {
                    self.performance.game_render_calls += 1;
                    let rendered = host.render_presented(width, height);
                    match rendered {
                        Ok(Some(frame)) => {
                            match player::update_presented_texture(
                                ui,
                                &mut self.texture,
                                &mut self.gpu_texture,
                                self.gpu_bridge.as_deref(),
                                &frame,
                            ) {
                                Ok(true) => {
                                    self.displayed_timings.clone_from(&frame.timings);
                                    self.displayed_camera = host.last_presented_camera();
                                    self.displayed_settings =
                                        host.last_presented_settings().clone();
                                    self.game_frame.key = Some(GameFrameKey {
                                        camera: host.last_presented_camera().unwrap_or(key.camera),
                                        revision: host
                                            .last_presented_revision()
                                            .unwrap_or(key.revision),
                                        ..key
                                    });
                                    if host.has_pending_presentation() {
                                        ui.ctx().request_repaint();
                                    }
                                    update_render_diagnostic(
                                        &mut self.error,
                                        &mut self.render_error,
                                        Ok(()),
                                    );
                                }
                                Ok(false) => {
                                    self.game_frame = GameFrameCache::default();
                                    ui.ctx().request_repaint_after(Duration::from_millis(1));
                                }
                                Err(error) => update_render_diagnostic(
                                    &mut self.error,
                                    &mut self.render_error,
                                    Err(error),
                                ),
                            }
                        }
                        Ok(None) => {
                            self.game_frame = GameFrameCache::default();
                            ui.ctx().request_repaint_after(Duration::from_millis(1));
                        }
                        Err(error) => update_render_diagnostic(
                            &mut self.error,
                            &mut self.render_error,
                            Err(error),
                        ),
                    }
                } else {
                    self.performance.game_frame_reuses += 1;
                }
                // Input collection and HUD above/below always execute, including
                // cached/multipass frames. Rendering is independently paced.
                ui.ctx().request_repaint_after(if *playing {
                    Duration::from_secs_f64(1. / 60.)
                } else {
                    Duration::from_millis(250)
                });
                if let Some(texture) =
                    player::presentation_texture_id(&self.texture, &self.gpu_texture)
                {
                    ui.painter().image(
                        texture,
                        rect,
                        egui::Rect::from_min_max(egui::Pos2::ZERO, egui::Pos2::new(1., 1.)),
                        Color32::WHITE,
                    );
                }
                let profile_blocks_input = self.profile_frames
                    && game_timing_overlay::show(ui, rect, self.displayed_timings.as_deref());
                if !self.play_session {
                    stopped_game_hint(ui, rect);
                    return false;
                }
                let status = module_engine_core::GameUiStatus {
                    can_close_application: false,
                    services: host.services.diagnostics(),
                    errors: self
                        .error
                        .iter()
                        .chain(self.render_error.iter())
                        .cloned()
                        .collect(),
                };
                let menu_data = host
                    .player_settings_snapshot()
                    .and_then(|settings| host.script_ui_snapshot().map(|menus| (settings, menus)));
                let script_ui = match menu_data {
                    Ok((settings, menus)) => module_engine_player::script_ui::draw_script_ui(
                        ui,
                        rect,
                        &menus,
                        &settings,
                        &self.displayed_settings,
                        None,
                    ),
                    Err(error) => {
                        ui.colored_label(Color32::LIGHT_RED, error);
                        Default::default()
                    }
                };
                let collected = player::collect_input_with_status_for(
                    ui,
                    &response,
                    player::InputCollection {
                        id: host.presentation_id(),
                        rect,
                        state: host.session.state(),
                        camera: self.displayed_camera.unwrap_or(host.camera),
                        aim: if profile_blocks_input { None } else { aim },
                        respect_editor_focus: true,
                        world_enabled: *playing && !script_ui.blocks_world && !profile_blocks_input,
                    },
                    &status,
                );
                let active = ui.input(|i| i.focused)
                    && (response.hovered()
                        || response.has_focus()
                        || collected.controls_active
                        || script_ui.blocks_world);
                let mut input = collected.input;
                input.actions.extend(script_ui.input.actions);
                input.action_values.extend(script_ui.input.action_values);
                if active && (*playing || input.restart) {
                    self.aim_input = input.clone();
                    merge_view_input(&mut self.input, input, active);
                }
            }
        } else if self.game_preparation.is_some() {
            ui.spinner();
            ui.label("Game is preparing in the background. You can keep working in the editor.");
        }
        false
    }
    fn worker_scene_ui(&mut self, ui: &mut egui::Ui, playing: bool) {
        self.worker_view_visible = true;
        let Some(snapshot) = self.worker_snapshot.clone() else {
            ui.spinner();
            ui.label("Game is preparing in the background. You can keep working in the editor.");
            ui.ctx().request_repaint_after(Duration::from_millis(16));
            return;
        };
        let size = ui.available_size().max(Vec2::splat(1.));
        let (rect, response) = crate::app::editor_ui::image_area(ui, size, egui::Sense::click());
        let aim = if self.play_session {
            player::preview_aim_for(
                snapshot.presentation_ids.first().map(String::as_str),
                &snapshot.state,
                &self.aim_input,
                playing
                    && response.hovered()
                    && ui.input(|input| input.focused)
                    && (!ui.ctx().egui_wants_keyboard_input() || response.has_focus()),
                false,
            )
        } else {
            None
        };
        if rect.width() <= 2. || rect.height() <= 2. {
            return;
        }
        let physical = rect.size() * ui.ctx().pixels_per_point();
        let size = [
            physical.x.round().max(1.) as usize,
            physical.y.round().max(1.) as usize,
        ];
        self.requested_viewport = Some(self.requested_viewport.map_or(size, |previous| {
            [previous[0].max(size[0]), previous[1].max(size[1])]
        }));
        if let Some(frame) = &snapshot.frame {
            if self
                .worker_frame
                .as_ref()
                .is_none_or(|previous| !Arc::ptr_eq(previous, frame))
            {
                match player::update_presented_texture(
                    ui,
                    &mut self.texture,
                    &mut self.gpu_texture,
                    self.gpu_bridge.as_deref(),
                    frame,
                ) {
                    Ok(true) => {
                        self.worker_frame = Some(frame.clone());
                        self.displayed_timings.clone_from(&frame.timings);
                        self.displayed_camera = Some(snapshot.camera);
                        self.displayed_settings = snapshot.frame_settings.clone();
                        self.performance.game_render_calls += 1;
                        update_render_diagnostic(&mut self.error, &mut self.render_error, Ok(()));
                    }
                    Ok(false) => ui.ctx().request_repaint(),
                    Err(error) => update_render_diagnostic(
                        &mut self.error,
                        &mut self.render_error,
                        Err(error),
                    ),
                }
            } else {
                self.performance.game_frame_reuses += 1;
            }
        }
        if let Some(texture) = player::presentation_texture_id(&self.texture, &self.gpu_texture) {
            ui.painter().image(
                texture,
                rect,
                egui::Rect::from_min_max(egui::Pos2::ZERO, egui::Pos2::new(1., 1.)),
                Color32::WHITE,
            );
        } else {
            ui.painter().text(
                rect.center(),
                egui::Align2::CENTER_CENTER,
                "Preparing the first frame…",
                egui::FontId::proportional(14.),
                Color32::LIGHT_GRAY,
            );
        }
        let profile_blocks_input = self.profile_frames
            && game_timing_overlay::show(ui, rect, self.displayed_timings.as_deref());
        if !self.play_session {
            stopped_game_hint(ui, rect);
            ui.ctx().request_repaint_after(if playing {
                Duration::from_secs_f64(1. / 60.)
            } else {
                Duration::from_millis(250)
            });
            return;
        }
        let status = module_engine_core::GameUiStatus {
            can_close_application: false,
            services: snapshot.service_diagnostics.clone(),
            errors: snapshot
                .fault
                .iter()
                .chain(snapshot.preparation_error.iter())
                .chain(snapshot.render_error.iter())
                .cloned()
                .collect(),
        };
        let script_ui = module_engine_player::script_ui::draw_script_ui(
            ui,
            rect,
            &snapshot.script_ui,
            &snapshot.player_settings,
            &self.displayed_settings,
            // Render diagnostics have their own status; valid menu choices
            // remain usable to recover from a failed frame.
            snapshot.script_ui_error.as_deref(),
        );
        let collected = player::collect_input_with_status_for(
            ui,
            &response,
            player::InputCollection {
                id: snapshot.presentation_ids.first().map(String::as_str),
                rect,
                state: &snapshot.state,
                camera: self.displayed_camera.unwrap_or(snapshot.camera),
                aim: if profile_blocks_input { None } else { aim },
                respect_editor_focus: true,
                world_enabled: playing && !script_ui.blocks_world && !profile_blocks_input,
            },
            &status,
        );
        let active = ui.input(|i| i.focused)
            && (response.hovered()
                || response.has_focus()
                || collected.controls_active
                || script_ui.blocks_world);
        let mut input = collected.input;
        input.actions.extend(script_ui.input.actions);
        input.action_values.extend(script_ui.input.action_values);
        if active && (playing || input.restart) {
            self.aim_input = input.clone();
            merge_view_input(&mut self.input, input, active);
        }
        ui.ctx().request_repaint_after(if playing {
            Duration::from_secs_f64(1. / 60.)
        } else {
            Duration::from_millis(250)
        });
    }
    #[cfg(any(test, feature = "verification"))]
    pub fn inspector_ui(&mut self, ui: &mut egui::Ui, document: &mut GraphDocument) -> bool {
        if let Some((game, changes)) = self.edit_inspector(ui, document, None) {
            let changed = document.game.as_ref() != Some(&game);
            document.game = Some(game);
            self.accept_inspector_changes(changes);
            return changed;
        }
        false
    }

    pub(crate) fn accept_inspector_changes(&mut self, changes: InspectorChanges) {
        for (name, value) in changes.fields {
            self.inspector_drafts
                .accept(&name, value, &mut self.component_drafts);
        }
        if changes.raw {
            self.inspector_drafts.accept_raw(&self.advanced);
        }
    }

    pub(crate) fn edit_inspector(
        &mut self,
        ui: &mut egui::Ui,
        document: &GraphDocument,
        revision: Option<u64>,
    ) -> Option<(GameProject, InspectorChanges)> {
        let Some(game) = document.game.as_ref() else {
            ui.label("No authored scene");
            return None;
        };
        self.normalize_selection(game);
        let backend = self.backend_root.as_deref().unwrap_or(Path::new("."));
        let prepared = match &self.inspector_cache {
            Some(cache)
                if revision == Some(cache.revision)
                    && backend == cache.backend
                    && self.scene == cache.scene
                    && self.selected == cache.selected =>
            {
                Arc::clone(&cache.prepared)
            }
            _ => {
                let composition = match crate::host::composition_at(backend) {
                    Ok(composition) => composition,
                    Err(error) => {
                        ui.colored_label(Color32::LIGHT_RED, &error);
                        self.error = Some(error);
                        return None;
                    }
                };
                let source = match InspectorSource::prepare(
                    ui,
                    document,
                    game,
                    &composition,
                    &self.scene,
                    self.selected,
                ) {
                    Ok(source) => source,
                    Err(error) => {
                        self.error = Some(error);
                        return None;
                    }
                };
                let prepared = Arc::new((composition, source));
                self.inspector_cache = revision.map(|revision| InspectorCache {
                    revision,
                    backend: backend.to_path_buf(),
                    scene: self.scene.clone(),
                    selected: self.selected,
                    prepared: Arc::clone(&prepared),
                });
                prepared
            }
        };
        let (composition, source) = &*prepared;
        self.draw_inspector(ui, game, composition, source)
    }

    #[cfg(test)]
    fn inspector_ui_with_composition(
        &mut self,
        ui: &mut egui::Ui,
        document: &mut GraphDocument,
        composition: &CompositionContext,
    ) -> bool {
        let Some(game) = document.game.as_ref() else {
            ui.label("No authored scene");
            return false;
        };
        self.normalize_selection(game);
        let source = match InspectorSource::prepare(
            ui,
            document,
            game,
            composition,
            &self.scene,
            self.selected,
        ) {
            Ok(source) => source,
            Err(error) => {
                self.error = Some(error);
                return false;
            }
        };
        if let Some((game, changes)) = self.draw_inspector(ui, game, composition, &source) {
            let changed = document.game.as_ref() != Some(&game);
            document.game = Some(game);
            self.accept_inspector_changes(changes);
            return changed;
        }
        false
    }

    fn draw_inspector(
        &mut self,
        ui: &mut egui::Ui,
        original: &GameProject,
        composition: &CompositionContext,
        source: &InspectorSource,
    ) -> Option<(GameProject, InspectorChanges)> {
        // Edit only the selected object. A repaint must not duplicate unrelated
        // scenes or prefabs, or compare the whole project to discover a no-op.
        let mut game = std::borrow::Cow::Borrowed(original);
        let mut changes = InspectorChanges::default();
        let InspectorSource {
            activity,
            manifest,
            resolved,
            draft_schemas,
            raw,
        } = source;
        let active = &activity.components;
        let schemas = composition.systems.components();
        let fields = ComponentEditorContext {
            modules: &activity.modules,
            components: &activity.components,
            entities: resolved,
            manifest,
        };
        let pending = self.has_inspector_drafts();
        ui.add_sized(
            [ui.available_width(), 28.],
            egui::Label::new(if pending {
                "Inspector drafts · unapplied"
            } else {
                "Inspector drafts · none"
            })
            .truncate(),
        );
        if ui
            .add_enabled(pending, egui::Button::new("Discard Inspector drafts"))
            .clicked()
        {
            self.discard_inspector_drafts();
        }
        if self.selected.is_none() {
            ui.label("Select an object in Scene or Hierarchy.");
        }
        if self.play_session {
            ui.label("Play · editing is available after Stop");
        }
        egui::ScrollArea::vertical().show(ui,|ui|{
            if let Some(id) = self.selected
                && let Some(entity) = resolved.iter().find(|entity| entity.object.id == id)
                && let Some(scene) = original.scenes.get(&self.scene)
                && let Some(index) = scene.objects.iter().position(|object| object.object.id == id)
            {
                let templates = &original.prefabs;
                let attached = entity.components.keys().cloned().collect::<BTreeSet<_>>();
                let parents = scene.objects.iter().filter(|object| object.object.id != id).map(|object| object.object.id);
                let mut edited = scene.objects[index].clone();
                let object = &mut edited;
                let prefab = object.prefab.as_ref().and_then(|name| templates.get(name));
                let draft_base=entity.components.clone();
                self.inspector_drafts.activate((self.scene.clone(),id),draft_base,draft_schemas.clone(),raw.clone().unwrap_or_default(),&mut self.component_drafts,&mut self.advanced);
                ui.add_enabled_ui(!self.play_session,|ui|{
                    ui.label(egui::RichText::new(hierarchy_ui::object_label(object)).size(20.).strong());
                    ui.small(object.prefab.as_deref().map_or("Local object".into(),|name|format!("Linked template: {name}")));
                    crate::app::editor_ui::section(ui,"Transform");
                    ui.scope(|ui|{ui.set_max_width(ui.available_width().min(720.));
                        for(name,values)in ComponentRegistry::TRANSFORM.fields_mut(&mut object.object.transform){
                            let narrow=ui.available_width()<360.;
                            if narrow {ui.label(name);}
                            ui.horizontal(|ui|{
                                if !narrow{ui.add_sized([112.,28.],egui::Label::new(name));}
                                let width=((ui.available_width()-16.)/3.).clamp(20.,160.);
                                for (axis,value) in ["X","Y","Z"].into_iter().zip(values){ui.add_sized([width,28.],egui::DragValue::new(value).speed(0.05).max_decimals(3).prefix(format!("{axis} ")));}
                            });
                        }
                    });
                    egui::ComboBox::from_id_salt("object-parent").selected_text(object.object.parent.map_or("Root".into(),|parent|parent.to_string())).show_ui(ui,|ui|{
                        ui.selectable_value(&mut object.object.parent,None,"Root");for parent in parents{ui.selectable_value(&mut object.object.parent,Some(parent),parent.to_string());}
                    });
                    let mut color=entity.object.color;
                    if ui.color_edit_button_srgba_unmultiplied(&mut color).changed(){object.object.color=color;if let Some(base)=prefab{if color==base.color{object.overrides.remove("color");}else{object.overrides.insert("color".into(),json!(color));}}}
                    let before=object.prefab.clone();
                    egui::ComboBox::from_id_salt("object-prefab").selected_text(object.prefab.as_deref().unwrap_or("No template")).show_ui(ui,|ui|{
                        ui.selectable_value(&mut object.prefab,None,"No template");for name in templates.keys(){ui.selectable_value(&mut object.prefab,Some(name.clone()),name);}
                    });
                    if object.prefab!=before{link_template(object,entity,templates);}
                    let visible=self.component_drafts.keys().filter(|name|active.contains(*name)&&schemas.schema(name).is_some()).cloned().collect::<Vec<_>>();
                    for name in visible{let schema=schemas.schema(&name).unwrap();ui.add_space(16.);ui.push_id(&name,|ui|{egui::CollapsingHeader::new(egui::RichText::new(&schema.label).size(16.).strong()).default_open(true).show(ui,|ui|{
                        ui.small(format!("{} · contract {}",schema.owner_module,schema.version));
                        ui.small(component_origin(object,prefab,&name));
                        let draft=self.component_drafts.get_mut(&name).unwrap();component_editor(ui,schema,draft,&attached,&fields);let value=draft.clone();
                        ui.horizontal_wrapped(|ui|{
                            let conflict=self.inspector_drafts.conflict(&name);
                            if conflict{ui.colored_label(Color32::LIGHT_RED,"Source changed. Discard this draft before editing the new version.");}
                            if ui.add_enabled(!conflict,egui::Button::new("Apply fields")).clicked()
                                && self.inspector_drafts.changed(&name,&self.component_drafts)
                            {
                                apply_component_with_defaults(object,prefab,&name,value,Some(&schema.defaults));
                                let accepted=schemas.resolve_component(&name,&component_value(object,prefab,&name));
                                changes.fields.push((name.clone(), Some(accepted)));
                            }
                            if ui.button("Discard fields").clicked(){let current=entity.components.get(&name).cloned();self.inspector_drafts.accept(&name,current,&mut self.component_drafts);}
                            if prefab.is_some_and(|prefab|prefab.components.contains_key(&name)){
                                if ui.button("Inherit defaults").clicked() {
                                    reset_component(object,prefab,&name);
                                    let accepted=schemas.resolve_component(&name,&component_value(object,prefab,&name));
                                    changes.fields.push((name.clone(), Some(accepted)));
                                }
                            } else if ui.button("Remove component").clicked() {
                                reset_component(object,prefab,&name);
                                changes.fields.push((name.clone(), None));
                            }
                        });
                        ui.small(if self.inspector_drafts.changed(&name,&self.component_drafts){"Local draft · not yet applied"}else{"Fields match authored values"});
                    });});}
                    egui::ComboBox::from_id_salt("add-game-component").selected_text("+ Component from active modules").show_ui(ui,|ui|{
                        for name in active{if let Some(schema)=schemas.schema(name)&&!self.component_drafts.contains_key(name)&&ui.button(&schema.label).clicked(){self.component_drafts.insert(name.clone(),schema.defaults.clone());}}
                    });
                    let hidden=entity.components.keys().filter(|name|!active.contains(*name)||schemas.schema(name).is_none()).count();if hidden>0{ui.label(format!("{hidden} inactive or unknown component records preserved; see Advanced"));}
                    ui.collapsing("Advanced: components / overrides / references",|ui|{
                        if self.inspector_drafts.raw_conflict(){ui.colored_label(Color32::LIGHT_RED,"Authored data changed; discard the raw draft before applying another version.");}
                        ui.add(egui::TextEdit::multiline(&mut self.advanced).code_editor().desired_rows(12).desired_width(f32::INFINITY));
                        if ui.add_enabled(!self.inspector_drafts.raw_conflict(),egui::Button::new("Apply raw JSON")).clicked() {
                            match apply_raw_object(object,&self.advanced) {
                                Ok(()) => changes.raw = true,
                                Err(error) => self.error = Some(error),
                            }
                        }
                    });
                });
                if active.contains("mesh")||active.contains("material"){self.asset_ui(ui,manifest,object,prefab,!self.play_session);}
                if active.contains("mesh"){self.animation_ui(ui,manifest,object,prefab,&composition.animation);}
                ui.add_enabled_ui(!self.play_session,|ui|{ui.horizontal_wrapped(|ui|{ui.label("New linked template");ui.text_edit_singleline(&mut self.template_name);});});
                if edited != scene.objects[index] {
                    game.to_mut().scenes.get_mut(&self.scene).unwrap().objects[index] = edited;
                }
                if ui.add_enabled(!self.play_session, egui::Button::new("Create template from selected")).clicked() {
                    match create_template(game.to_mut(), &self.scene, entity, &self.template_name) {
                        Ok(_) => self.template_name.clear(),
                        Err(error) => self.error = Some(error),
                    }
                }
                if let Some(name) = game.scenes[&self.scene].objects[index].prefab.as_ref()
                    && let Some(template) = game.prefabs.get(name)
                    && let Some(replacement) = self.linked_template_ui(ui, name, template, schemas, &fields)
                {
                    let key = name.clone();
                    game.to_mut().prefabs.insert(key, replacement);
                }
            }
        });
        // A formatting-only Apply or a reset to the inherited value can be
        // accepted without creating a new authored revision.
        let applied = changes.raw || !changes.fields.is_empty();
        match game {
            std::borrow::Cow::Borrowed(_) if !applied => None,
            std::borrow::Cow::Owned(ref value) if !applied && value == original => None,
            candidate => Some((candidate.into_owned(), changes)),
        }
    }

    fn linked_template_ui(
        &mut self,
        ui: &mut egui::Ui,
        name: &str,
        template: &Prefab,
        schemas: &ComponentRegistry,
        fields: &ComponentEditorContext<'_>,
    ) -> Option<Prefab> {
        let mut replacement = None;
        ui.collapsing(format!("Linked template source: {name}"), |ui| {
            let mut draft = self
                .template_drafts
                .remove(name)
                .filter(|draft| draft.value != *template)
                .unwrap_or_else(|| TemplateDraft {
                    base: template.clone(),
                    value: template.clone(),
                });
            let conflict = draft.base != *template;
            if conflict {
                ui.colored_label(Color32::LIGHT_RED, "Template source changed. Discard Inspector drafts before editing the new version.");
            }
            ui.add_enabled_ui(!self.play_session && !conflict, |ui| {
                ui.color_edit_button_srgba_unmultiplied(&mut draft.value.color);
                let attached = draft.value.components.keys().cloned().collect::<BTreeSet<_>>();
                for (component, value) in &mut draft.value.components {
                    if fields.components.contains(component) && let Some(schema) = schemas.schema(component) {
                        ui.push_id((name, component), |ui| {
                            ui.collapsing(&schema.label, |ui| {
                                let mut edited = schemas.resolve_component(component, value);
                                if component_editor(ui, schema, &mut edited, &attached, fields) {
                                    schemas.apply_component_edits(component, value, &edited);
                                }
                            });
                        });
                    }
                }
                if ui.add_enabled(draft.value != draft.base, egui::Button::new("Apply template defaults to instances")).clicked() {
                    replacement = Some(draft.value.clone());
                }
            });
            // The editor still has to validate and publish this candidate. Keep
            // the draft until the authored template actually accepts its value.
            if draft.value != draft.base {
                self.template_drafts.insert(name.to_owned(), draft);
            }
        });
        replacement
    }
    /// Shared controls for both the Rust editor and the Game window. Compiled
    /// instances and rejected state belong to Game, independently of preview Scripts.
    pub fn custom_editor_ui(
        &mut self,
        ui: &mut egui::Ui,
        id: &str,
        source: Option<&str>,
        compile_root: Option<&Path>,
    ) {
        let custom_pending = self.pending.is_some()
            || self
                .worker_requests
                .values()
                .any(|request| matches!(request, WorkerRequest::Custom(_)));
        let instances = if let Some(snapshot) = &self.worker_snapshot {
            snapshot
                .custom
                .iter()
                .filter(|instance| instance.source_id == id)
                .count()
        } else {
            self.host.as_ref().map_or(0, |host| {
                host.script_sources
                    .values()
                    .filter(|source| source.as_str() == id)
                    .count()
            })
        };
        let available = !custom_pending
            && self.game_preparation.is_none()
            && instances > 0
            && compile_root.is_some()
            && source.is_some();
        if ui
            .add_enabled(available, egui::Button::new("Apply Rust"))
            .clicked()
            && let (Some(source), Some(root)) = (source, compile_root)
        {
            self.request_custom(id, source, root);
        }
        if let Some((pending, _)) = &self.pending {
            ui.horizontal(|ui| { ui.spinner(); ui.label(format!("Game Rust {pending}: compiling in the background; wait for completion before the next Apply.")); });
        } else if self
            .worker_requests
            .values()
            .any(|request| matches!(request, WorkerRequest::Custom(_)))
        {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label("Game Rust: waiting to apply between game ticks…");
            });
        } else if self.game_preparation.is_some() {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label("Preparing Game to apply Rust…");
            });
        } else if !self.has_game_host() || instances == 0 {
            ui.label("Game Custom is not ready yet. Preparation diagnostics are shown below and in operation status.");
        } else if compile_root.is_none() {
            ui.colored_label(
                Color32::LIGHT_RED,
                "The Rust compiler is unavailable for this package.",
            );
        }
        if let Some(error) = self.custom_errors.get(id) {
            egui::CollapsingHeader::new("Game Rust diagnostics")
                .default_open(true)
                .show(ui, |ui| {
                    ui.colored_label(Color32::LIGHT_RED, error);
                });
        }
        if let Some(snapshot) = &self.worker_snapshot {
            let mut current = 0;
            let mut previous = 0;
            for instance in snapshot
                .custom
                .iter()
                .filter(|instance| instance.source_id == id)
            {
                if Some(instance.source.as_str()) == source {
                    current += 1;
                } else {
                    previous += 1;
                }
                if let Some(error) = &instance.error {
                    ui.colored_label(
                        Color32::LIGHT_RED,
                        format!("Game instance {}: {error}", instance.instance),
                    );
                }
            }
            if current + previous > 0 {
                ui.label(if previous == 0 {
                    format!("Game: current source is compiled in {current} instances.")
                } else {
                    format!("Game: previous compiled version — {previous} instances, current — {current}.")
                });
            }
        } else if let Some(host) = &self.host {
            let mut current = 0;
            let mut previous = 0;
            for (instance, source_id) in &host.script_sources {
                if source_id != id {
                    continue;
                }
                if let Some(slot) = host.slots.get(instance) {
                    match slot.lock() {
                        Ok(active) if Some(active.source()) == source => current += 1,
                        Ok(_) => previous += 1,
                        Err(_) => {
                            ui.colored_label(
                                Color32::LIGHT_RED,
                                format!("Game instance {instance}: Custom slot poisoned"),
                            );
                        }
                    }
                }
            }
            if current + previous > 0 {
                ui.label(if previous == 0 {
                    format!("Game: current source is compiled in {current} instances.")
                } else {
                    format!("Game: previous compiled version — {previous} instances, current — {current}.")
                });
            }
        }
        let rejected = if let Some(snapshot) = &self.worker_snapshot {
            snapshot
                .rejected
                .get(id)
                .map(|candidate| (id.to_owned(), candidate.source.clone()))
        } else {
            self.rejected
                .as_ref()
                .filter(|(rejected_id, _)| rejected_id == id)
                .map(|(id, candidate)| (id.clone(), candidate.source().to_owned()))
        };
        if let Some((rejected_id, candidate_source)) = rejected {
            if let Some(candidate) = self
                .worker_snapshot
                .as_ref()
                .and_then(|snapshot| snapshot.rejected.get(id))
            {
                ui.colored_label(
                    Color32::LIGHT_RED,
                    format!(
                        "Game Rust, request #{}: {}",
                        candidate.request, candidate.error
                    ),
                );
            }
            let fresh = source == Some(candidate_source.as_str());
            ui.collapsing("Incompatible Game candidate: saved source", |ui| {
                ui.code(&candidate_source);
            });
            if !fresh {
                ui.colored_label(Color32::LIGHT_RED, "The candidate belongs to the previous source. Apply the current Rust before resetting or migrating state.");
            }
            ui.add_enabled_ui(fresh && !custom_pending, |ui| {
                if ui.button("Apply with state reset").clicked() {
                    let _ =
                        self.apply_rejected_custom(&rejected_id, source.unwrap_or_default(), None);
                }
                ui.collapsing("Explicit Game state migration (JSON)", |ui| {
                    ui.add(
                        egui::TextEdit::multiline(&mut self.migration)
                            .code_editor()
                            .desired_rows(4),
                    );
                    if ui.button("Apply with this state").clicked() {
                        match module_engine_project::parse_authored_json(&self.migration) {
                            Ok(state) => {
                                let _ = self.apply_rejected_custom(
                                    &rejected_id,
                                    source.unwrap_or_default(),
                                    Some(state),
                                );
                            }
                            Err(error) => {
                                self.custom_errors.insert(rejected_id.clone(), error);
                            }
                        }
                    }
                });
            });
        }
    }

    pub fn apply_rejected_custom(
        &mut self,
        id: &str,
        current_source: &str,
        state: Option<Value>,
    ) -> Result<(), String> {
        if self.worker.is_some() {
            if self.pending.is_some()
                || self
                    .worker_requests
                    .values()
                    .any(|request| matches!(request, WorkerRequest::Custom(_)))
            {
                return Err("Wait for Game Rust application to finish".into());
            }
            let snapshot = self
                .worker_snapshot
                .as_ref()
                .ok_or("Game is not ready yet")?;
            let candidate = snapshot
                .rejected
                .get(id)
                .ok_or("No rejected Game Rust candidate")?;
            if candidate.source != current_source {
                return Err("Game Rust candidate is stale; apply the current source first".into());
            }
            let epoch = snapshot.epoch;
            let mode = state.map_or(CustomApplyMode::Reset, CustomApplyMode::Migrate);
            let request = self.next_worker_request(WorkerRequest::Custom(id.into()));
            self.queue_worker_command(WorkerCommand::ApplyRejected {
                id: id.into(),
                source: current_source.into(),
                mode,
                request,
                epoch,
            });
            let progress = BuildProgress::new(format!("Rust Custom {id}: applying state"));
            progress.stage("Waiting to apply between game ticks");
            self.custom_activity = Some(progress);
            return Ok(());
        }
        let result = (|| {
            if self.pending.is_some() {
                return Err("Wait for Game Rust compilation to finish".into());
            }
            let (candidate_id, candidate) = self
                .rejected
                .as_ref()
                .ok_or("No rejected Game Rust candidate")?;
            if candidate_id != id || candidate.source() != current_source {
                return Err("Game Rust candidate is stale; apply the current source first".into());
            }
            let host = self.host.as_mut().ok_or("Game is not ready yet")?;
            if let Some(state) = state {
                host.apply_candidate_migrated(id, candidate, state)
            } else {
                host.apply_candidate(id, candidate.clone(), true)
            }
        })();
        let progress = BuildProgress::new(format!("Rust Custom {id}: applying state"));
        match &result {
            Ok(()) => {
                self.rejected = None;
                self.custom_errors.remove(id);
                self.error = None;
                progress.succeed("Game Rust and state applied");
            }
            Err(error) => {
                self.custom_errors.insert(id.into(), error.clone());
                self.error = Some(error.clone());
                progress.fail(error.clone());
            }
        }
        self.custom_activity = Some(progress);
        result
    }

    pub fn set_animation_context(&mut self, root: &Path, selection_enabled: bool) {
        if self
            .animation_models
            .as_ref()
            .is_none_or(|(previous, _)| previous != root)
        {
            self.animation_models = module_engine_content::ContentLibrary::new(root)
                .ok()
                .map(|content| (root.to_path_buf(), content));
        }
        self.animation_selection_enabled = selection_enabled;
    }

    fn animation_model(
        &mut self,
        manifest: &module_engine_project::AssetManifest,
        mesh: &Value,
    ) -> Result<Option<std::sync::Arc<module_engine_content::LoadedModel>>, String> {
        let Some(path) = mesh.get("path").and_then(Value::as_str) else {
            return Ok(None);
        };
        let (_, content) = self
            .animation_models
            .as_mut()
            .ok_or("Model content is unavailable")?;
        content.set_asset_paths(manifest.asset_paths());
        let model = content.load_model(path)?;
        Ok((!model.pose_nodes().is_empty()).then_some(model))
    }

    pub(crate) fn inspect_pose_alternatives(
        &mut self,
        document: &GraphDocument,
        solvers: &module_engine_core::PoseRegistry,
    ) -> Result<Option<PoseAlternatives>, String> {
        let Some(game) = document.game.as_ref() else {
            return Ok(None);
        };
        let Some(object) = self.selected.and_then(|id| {
            game.scenes
                .get(&self.scene)?
                .objects
                .iter()
                .find(|o| o.object.id == id)
        }) else {
            return Ok(None);
        };
        let prefab = object
            .prefab
            .as_ref()
            .and_then(|name| game.prefabs.get(name));
        let mesh = component_value(object, prefab, "mesh");
        let object = hierarchy_ui::object_label(object);
        let manifest = module_engine_project::AssetManifest::from_value(&document.asset_manifest)?;
        let model = self.animation_model(&manifest, &mesh)?;
        let selected = model
            .as_ref()
            .map(|_| solvers.select(mesh.get(module_engine_core::MESH_ANIMATION_KEY)))
            .transpose()?
            .flatten();
        Ok(Some(PoseAlternatives {
            object,
            model,
            selected,
        }))
    }

    fn animation_ui(
        &mut self,
        ui: &mut egui::Ui,
        manifest: &module_engine_project::AssetManifest,
        object: &mut AuthoredObject,
        prefab: Option<&Prefab>,
        solvers: &module_engine_core::PoseRegistry,
    ) {
        use module_engine_core::{MESH_ANIMATION_KEY, PoseParameterKind, pose_parameters};
        let mesh = component_value(object, prefab, "mesh");
        let Ok(Some(model)) = self.animation_model(manifest, &mesh) else {
            return;
        };
        let original = mesh.get(MESH_ANIMATION_KEY);
        let Ok(mut selected) = solvers.select(original) else {
            return;
        };
        let mut binding = original.cloned().unwrap_or_else(|| json!({}));
        ui.collapsing("Animation", |ui| {
            ui.add_enabled_ui(
                !self.play_session && self.animation_selection_enabled,
                |ui| {
                    let previous = selected.map(|solver| solver.id);
                    let mut id = previous;
                    ui.label("Solver");
                    egui::ComboBox::from_id_salt("animation-solver")
                        .selected_text(selected.map_or("Off", |solver| solver.label))
                        .show_ui(ui, |ui| {
                            ui.selectable_value(&mut id, None, "Off");
                            for solver in solvers
                                .solvers()
                                .filter(|solver| model.supports_solver(solver))
                            {
                                ui.selectable_value(&mut id, Some(solver.id), solver.label);
                            }
                        });
                    if id != previous {
                        selected = solvers.solvers().find(|solver| Some(solver.id) == id);
                        binding["solver"] =
                            selected.map_or(Value::Null, |solver| solver.selection());
                    }
                },
            );
            if !self.animation_selection_enabled {
                ui.small("The installed package defines the solver selection.");
            }
            let Some(solver) = selected else {
                return;
            };
            ui.add_enabled_ui(!self.play_session, |ui| {
                for parameter in solver.parameters {
                    ui.push_id(parameter.id, |ui| {
                        ui.label(parameter.label);
                        let value = pose_parameters(Some(&binding), solver).get(parameter.id);
                        let edited = match parameter.kind {
                            PoseParameterKind::Clip => {
                                let initial = value
                                    .and_then(Value::as_u64)
                                    .and_then(|v| usize::try_from(v).ok());
                                let mut index = initial;
                                let label = |i: usize| {
                                    model
                                        .animation_clips()
                                        .get(i)
                                        .and_then(|clip| clip.name.clone())
                                        .unwrap_or_else(|| format!("Clip {}", i + 1))
                                };
                                egui::ComboBox::from_id_salt("clip")
                                    .selected_text(
                                        index.map_or_else(|| "First applicable clip".into(), label),
                                    )
                                    .show_ui(ui, |ui| {
                                        ui.selectable_value(
                                            &mut index,
                                            None,
                                            "First applicable clip",
                                        );
                                        for (i, clip) in model.animation_clips().iter().enumerate()
                                        {
                                            if clip.applicable() {
                                                ui.selectable_value(&mut index, Some(i), label(i));
                                            }
                                        }
                                    });
                                (index != initial).then(|| json!(index))
                            }
                            PoseParameterKind::Bone => {
                                let initial = value.and_then(Value::as_str);
                                let mut bone = initial;
                                egui::ComboBox::from_id_salt("bone")
                                    .selected_text(bone.unwrap_or("First named bone"))
                                    .show_ui(ui, |ui| {
                                        ui.selectable_value(&mut bone, None, "First named bone");
                                        for name in model
                                            .pose_nodes()
                                            .iter()
                                            .filter(|node| node.joint)
                                            .filter_map(|node| node.name.as_deref())
                                        {
                                            ui.selectable_value(&mut bone, Some(name), name);
                                        }
                                    });
                                (bone != initial).then(|| json!(bone))
                            }
                            PoseParameterKind::Number { default, min, max } => {
                                let mut number = value.and_then(Value::as_f64).unwrap_or(default);
                                ui.add_sized(
                                    [96., 28.],
                                    egui::DragValue::new(&mut number)
                                        .range(min..=max)
                                        .speed(0.05)
                                        .max_decimals(3),
                                )
                                .changed()
                                .then(|| json!(number))
                            }
                        };
                        if let Some(value) = edited {
                            if binding.get("solver").is_none() {
                                binding["solver"] = solver.selection();
                            }
                            let settings = &mut binding["settings"][solver.id];
                            if settings.is_null() {
                                *settings = json!({});
                            }
                            if let Some(fields) = settings.as_object_mut() {
                                fields.insert(parameter.id.into(), value);
                            }
                        }
                    });
                }
            });
        });
        if original.map_or_else(
            || binding.as_object().is_some_and(|fields| !fields.is_empty()),
            |original| *original != binding,
        ) {
            let local = object
                .components
                .entry("mesh".into())
                .or_insert_with(|| json!({}));
            let Some(local) = local.as_object_mut() else {
                self.error =
                    Some("The local mesh record must be an object to edit Animation.".into());
                return;
            };
            local.insert(MESH_ANIMATION_KEY.into(), binding);
            // The mesh field is an aggregate with exact provider IDs, including dots.
            let key = format!("mesh.{MESH_ANIMATION_KEY}");
            let attachments = component_attachments(object, prefab);
            object.overrides.retain(|path, _| {
                component_override_owner(path, attachments.iter().map(String::as_str))
                    != Some("mesh")
                    || (path != &key
                        && !path
                            .strip_prefix(&key)
                            .is_some_and(|tail| tail.starts_with('.')))
            });
        }
    }

    fn asset_ui(
        &mut self,
        ui: &mut egui::Ui,
        manifest: &module_engine_project::AssetManifest,
        object: &mut AuthoredObject,
        prefab: Option<&Prefab>,
        enabled: bool,
    ) {
        let response = egui::Frame::group(ui.style())
            .show(ui, |ui| {
                ui.label("Model / material resources");
                let mesh = component_value(object, prefab, "mesh");
                let material = component_value(object, prefab, "material");
                if let Some(reference) = mesh.get("path").and_then(Value::as_str) {
                    ui.label(format!("Model: {reference}"));
                }
                if let Some(reference) = material.get("base_color_texture").and_then(Value::as_str)
                {
                    ui.label(format!("Texture: {reference}"));
                }
                ui.label("Drag a model or texture from Assets here to assign it to the object.");
            })
            .response;
        if let Some(payload) = response.dnd_release_payload::<crate::assets_ui::AssetDrag>()
            && enabled
        {
            let result = manifest
                .resolve_reference(&payload.reference)
                .and_then(|path| {
                    let kind = asset_kind(&path).ok_or("Choose a static model or texture")?;
                    attach_resource(object, prefab, &payload.reference, kind)
                });
            match result {
                Ok(()) => {}
                Err(error) => self.error = Some(error),
            }
        }
    }
    #[cfg(test)]
    pub(crate) fn stage_execution_draft_for_test(
        &mut self,
        document: &GraphDocument,
        draft: ExecutionGraph,
    ) {
        self.graph_base = Some(document.game.as_ref().unwrap().execution.clone());
        self.graph_text = serde_json::to_string_pretty(&draft).unwrap();
        self.graph_draft = Some(draft);
        self.graph_text_dirty = false;
    }

    fn system_params_ui(&mut self, ui: &mut egui::Ui, node: &mut SystemNode) -> egui::Response {
        if self.params_id.as_deref() != Some(&node.id) {
            self.params = serde_json::to_string(&node.params).unwrap_or_default();
            self.params_id = Some(node.id.clone());
        }
        ui.horizontal_wrapped(|ui| {
            ui.label(&node.id);
            let edit = ui.text_edit_singleline(&mut self.params);
            if edit.changed() {
                self.params_dirty =
                    self.params != serde_json::to_string(&node.params).unwrap_or_default();
            }
            if ui.button("Update draft params").clicked() {
                match module_engine_project::parse_authored_json(&self.params) {
                    Ok(v) => {
                        node.params = v;
                        self.params_dirty = false;
                    }
                    Err(e) => self.error = Some(e),
                }
            }
            if self.params_dirty && ui.button("Reset params").clicked() {
                self.params = serde_json::to_string(&node.params).unwrap_or_default();
                self.params_dirty = false;
            }
            edit
        })
        .inner
    }

    pub fn systems_ui(
        &mut self,
        ui: &mut egui::Ui,
        document: &mut GraphDocument,
        root: &Path,
        modules: &ModuleRegistry,
    ) -> bool {
        let kind = match game_host::selected_world_kind(document, modules) {
            Ok(kind) => kind,
            Err(error) => {
                ui.colored_label(Color32::LIGHT_RED, error);
                return false;
            }
        };
        let Some(game) = document.game.as_ref() else {
            ui.label("This project has no gameplay graph");
            return false;
        };
        self.systems_navigation_ui(ui, &game.execution);
        if self.graph_base.as_ref() != Some(&game.execution) {
            if self.has_graph_draft() {
                ui.colored_label(Color32::LIGHT_RED, "The applied graph changed. The previous draft is retained. Restore its base or discard it before editing the new graph.");
                if ui.button("Discard draft").clicked() {
                    self.discard_graph_draft();
                }
                return false;
            }
            self.discard_graph_draft();
        }
        if self.graph_draft.is_none() {
            self.graph_draft = Some(game.execution.clone());
            self.graph_base = Some(game.execution.clone());
            self.graph_text = serde_json::to_string_pretty(&game.execution).unwrap_or_default();
        }
        if self.positions_root.as_deref() != Some(root) {
            let path = positions_path(root);
            self.positions = std::fs::read(&path)
                .ok()
                .filter(|b| b.len() <= 1024 * 1024)
                .and_then(|b| serde_json::from_slice(&b).ok())
                .unwrap_or_default();
            self.positions_root = Some(root.into());
        }
        let composition =
            match crate::host::composition_at(self.backend_root.as_deref().unwrap_or(root)) {
                Ok(composition) => composition,
                Err(e) => {
                    ui.colored_label(Color32::LIGHT_RED, e);
                    return false;
                }
            };
        let registry = &composition.systems;
        let modules = &composition.modules;
        let library = SystemLibrary::from_document(document);
        match &library {
            SystemLibrary::Known(available) => {
                let excluded = registry
                    .descriptors()
                    .filter(|d| !available.contains(&d.id))
                    .count();
                if excluded > 0 {
                    ui.label(format!("{excluded} installed modules are excluded from this project's Engine library. The node list explains each restriction."));
                }
            }
            SystemLibrary::Legacy => {
                ui.label("Engine library availability is unknown: this legacy project has no selected profile. Installed nodes can be drafted; Apply still validates the graph.");
            }
            SystemLibrary::Invalid(error) => {
                ui.colored_label(Color32::LIGHT_RED, format!("Engine library availability cannot be checked: {error}. Adding nodes is disabled; existing data is retained."));
            }
        }
        if self.graph_text_dirty {
            ui.label("Load edited JSON into the draft before applying.");
        }
        if self.params_dirty {
            ui.label("Finish editing the selected node with Update draft params or Reset params before switching nodes or applying the graph.");
        }
        let mut draft = self.graph_draft.clone().unwrap();
        let before = draft.clone();
        let update_source = sole_update_source(game, modules, &document.custom_sources);
        let mut apply = false;
        let mut discard = false;
        let mut params_changed = false;
        ui.horizontal_wrapped(|ui| {
            ui.strong("Gameplay Systems");
            apply = ui
                .add_enabled(
                    !self.play_session
                        && !self.has_unloaded_graph_text()
                        && self.graph_apply.is_none(),
                    egui::Button::new("Apply graph draft"),
                )
                .clicked();
            discard = ui.button("Discard draft").clicked();
            if self.preparing_graph() {
                ui.label("Preparing the graph and Scene. The previous graph is still active.");
            } else if self.has_graph_draft() {
                ui.label("Draft only. Apply it before changing the Engine library.");
            }
        });
        // Keep the current target and the action together, even when narrow
        // areas collapse the palette and the advanced JSON controls.
        if let Some((stage, node)) = draft.stages.iter().find_map(|stage| {
            stage
                .nodes
                .iter()
                .find(|node| self.systems.selected.as_ref() == Some(&node.id))
                .map(|node| (&stage.name, node))
        }) {
            let remove = ui
                .horizontal_wrapped(|ui| {
                    ui.label(format!("Selected: {stage} / {} · {}", node.id, node.module));
                    ui.add_enabled(
                        !self.play_session
                            && !self.has_unloaded_graph_text()
                            && !self.preparing_graph(),
                        egui::Button::new("Delete selected node"),
                    )
                    .clicked()
                })
                .inner;
            if remove {
                let ids = BTreeSet::from([node.id.clone()]);
                remove_execution_nodes(&mut draft, &ids);
                self.systems.select_only(None);
            }
        }
        if self.play_session {
            ui.label("Stop Play before applying a new execution graph.");
        }
        let region = ui.available_rect_before_wrap();
        let wide = region.width() >= 800.;
        let sidebar = egui::Rect::from_min_max(
            region.min,
            egui::pos2(region.left() + 300., region.bottom()),
        );
        let mut controls = |ui: &mut egui::Ui| {
            egui::CollapsingHeader::new("Stages, order and declared resources").show(ui,|ui|{
            let mut stage_move=None;let mut node_move=None;let mut stage_delete=None;
            for (i,stage) in draft.stages.iter_mut().enumerate(){ui.horizontal(|ui|{ui.add(egui::TextEdit::singleline(&mut stage.name).desired_width(120.));if ui.button("Earlier").clicked(){stage_move=Some((i,false));}
if ui.button("Later").clicked(){stage_move=Some((i,true));}
if ui.add_enabled(!self.params_dirty, egui::Button::new("Delete stage")).clicked(){stage_delete=Some(i);}});
                for (j,node) in stage.nodes.iter().enumerate(){ui.horizontal(|ui|{if ui.selectable_label(self.systems.selected.as_deref()==Some(&node.id),format!("{} · {}",node.id,node.module)).clicked() && !self.params_dirty {self.systems.select_only(Some(node.id.clone()));}
if ui.small_button("Earlier").clicked(){node_move=Some((i,j,false));}
if ui.small_button("Later").clicked(){node_move=Some((i,j,true));}});}
            }
            if let Some((i,down))=stage_move{move_item(&mut draft.stages,i,down);}
if let Some((i,j,down))=node_move{move_item(&mut draft.stages[i].nodes,j,down);}
if let Some(i)=stage_delete{draft.stages.remove(i);}
            if ui.button("+ Empty stage").clicked(){let name=unique_name("Stage",draft.stages.iter().map(|s|s.name.as_str()));draft.stages.push(SystemStage{name,nodes:vec![]});}
            if ui.button("Replace after constraints with displayed linear order").clicked(){linear_after(&mut draft);}
            ui.label("Moving nodes does not erase authored after constraints. Adjust them explicitly or use the linear-order action.");
            ui.separator();let mut remove=None;
            for (i,resource) in draft.resources.iter_mut().enumerate(){ui.horizontal(|ui|{ui.add(egui::TextEdit::singleline(&mut resource.name).desired_width(105.));ui.add(egui::TextEdit::singleline(&mut resource.data_type).desired_width(105.));ui.checkbox(&mut resource.external,"external");if ui.small_button("×").clicked(){remove=Some(i);}});}
            if let Some(i)=remove{draft.resources.remove(i);}
if ui.button("+ Resource").clicked(){let name=unique_name("resource",draft.resources.iter().map(|r|r.name.as_str()));draft.resources.push(SystemResource{name,data_type:"Value".into(),external:false,initial:Value::Null});}
            ui.label("Initial values, after constraints and all bindings are editable in the graph JSON below.");
        });
            ui.horizontal_wrapped(|ui| {
                egui::ComboBox::from_id_salt("system-palette")
                    .selected_text("+ Installed module in last stage")
                    .show_ui(ui, |ui| {
                        for descriptor in registry.descriptors() {
                            let reason = library.rejection(&descriptor.id);
                            let label = if reason.is_some() {
                                format!("{} · unavailable", descriptor.id)
                            } else {
                                descriptor.id.clone()
                            };
                            let add = ui
                                .add_enabled(reason.is_none(), egui::Button::new(label))
                                .clicked();
                            if let Some(reason) = reason {
                                ui.label(reason);
                            }
                            if add {
                                let id = unique_name(
                                    "system",
                                    draft
                                        .stages
                                        .iter()
                                        .flat_map(|s| &s.nodes)
                                        .map(|n| n.id.as_str()),
                                );
                                let bindings = descriptor
                                    .ports
                                    .iter()
                                    .filter_map(|p| {
                                        draft
                                            .resources
                                            .iter()
                                            .find(|r| r.data_type == p.data_type)
                                            .map(|r| (p.name.clone(), r.name.clone()))
                                    })
                                    .collect();
                                let node = SystemNode {
                                    id,
                                    module: descriptor.id.clone(),
                                    params: default_system_params(
                                        modules,
                                        &descriptor.id,
                                        update_source.as_deref(),
                                    ),
                                    bindings,
                                    after: vec![],
                                };
                                if let Some(stage) = draft.stages.last_mut() {
                                    stage.nodes.push(node);
                                } else {
                                    draft.stages.push(SystemStage {
                                        name: "Stage 1".into(),
                                        nodes: vec![node],
                                    });
                                }
                            }
                        }
                    });
            });
            if let Some(node) = draft
                .stages
                .iter_mut()
                .flat_map(|s| &mut s.nodes)
                .find(|n| self.systems.selected.as_deref() == Some(&n.id))
            {
                params_changed |= self.system_params_ui(ui, node).changed();
                for port in registry
                    .descriptor(&node.module)
                    .into_iter()
                    .flat_map(|d| &d.ports)
                {
                    ui.horizontal(|ui| {
                        ui.label(format!("{} ({})", port.name, port.data_type));
                        let mut binding =
                            node.bindings.get(&port.name).cloned().unwrap_or_default();
                        egui::ComboBox::from_id_salt(format!("binding-{}-{}", node.id, port.name))
                            .selected_text(binding.as_str())
                            .show_ui(ui, |ui| {
                                for resource in draft
                                    .resources
                                    .iter()
                                    .filter(|r| r.data_type == port.data_type)
                                {
                                    ui.selectable_value(
                                        &mut binding,
                                        resource.name.clone(),
                                        &resource.name,
                                    );
                                }
                            });
                        if node
                            .bindings
                            .get(&port.name)
                            .map(String::as_str)
                            .unwrap_or("")
                            != binding
                        {
                            node.bindings.insert(port.name.clone(), binding);
                        }
                    });
                }
            }
            if draft != before && !self.graph_text_dirty {
                self.graph_text = serde_json::to_string_pretty(&draft).unwrap_or_default();
            }
            ui.collapsing("Text graph: resources / stages / bindings / params", |ui| {
                if ui
                    .add(
                        egui::TextEdit::multiline(&mut self.graph_text)
                            .code_editor()
                            .desired_rows(14)
                            .desired_width(f32::INFINITY),
                    )
                    .changed()
                {
                    self.graph_text_dirty = true;
                }
                if ui.add_enabled(!self.params_dirty, egui::Button::new("Load JSON into draft")).clicked() {
                    match module_engine_project::parse_authored_json(&self.graph_text).and_then(
                        |value| {
                            serde_json::from_value::<ExecutionGraph>(value)
                                .map_err(|error| error.to_string())
                        },
                    ) {
                        Ok(value) => if let Err(reason) = library.additions(&draft, &value) {
                            self.error = Some(format!("JSON draft not loaded: {reason} Existing draft and edited text are retained."));
                        } else {
                            draft = value;
                            self.params_id = None;
                            self.graph_text_dirty = false;
                        },
                        Err(e) => self.error = Some(e),
                    }
                }
            });
        };
        if wide {
            ui.scope_builder(
                egui::UiBuilder::new()
                    .id_salt("execution-settings")
                    .max_rect(sidebar),
                |ui| {
                    ui.set_clip_rect(sidebar);
                    egui::ScrollArea::vertical().show(ui, |ui| controls(ui));
                },
            );
        } else {
            ui.collapsing("Execution settings and text draft", |ui| {
                egui::ScrollArea::vertical()
                    .max_height(200.)
                    .show(ui, |ui| controls(ui));
            });
        }
        let (nodes, edges) = canvas_data(&draft, registry, &mut self.positions);
        let mut moved = false;
        self.systems.palette = registry
            .descriptors()
            .filter(|d| library.rejection(&d.id).is_none())
            .map(|d| (d.id.clone(), d.id.clone()))
            .collect();
        self.systems.allow_delete = !self.has_unloaded_graph_text();
        let canvas_actions = if wide {
            let canvas = egui::Rect::from_min_max(
                egui::pos2(sidebar.right() + 16., region.top()),
                region.max,
            );
            ui.scope_builder(
                egui::UiBuilder::new()
                    .id_salt("execution-canvas")
                    .max_rect(canvas),
                |ui| {
                    ui.set_clip_rect(canvas);
                    self.focus_system_canvas(ui, &nodes);
                    canvas::draw(ui, &mut self.systems, &nodes, &edges)
                },
            )
            .inner
        } else {
            self.focus_system_canvas(ui, &nodes);
            canvas::draw(ui, &mut self.systems, &nodes, &edges)
        };
        if self.params_dirty && self.systems.selected != self.params_id {
            self.systems.select_only(self.params_id.clone());
        }
        for action in canvas_actions {
            match action {
                CanvasAction::Add(module, position) => {
                    if let Some(reason) = library.rejection(&module) {
                        self.error = Some(reason);
                        continue;
                    }
                    if let Some(descriptor) = registry.descriptor(&module) {
                        let id = unique_name(
                            "system",
                            draft
                                .stages
                                .iter()
                                .flat_map(|s| &s.nodes)
                                .map(|n| n.id.as_str()),
                        );
                        let bindings = descriptor
                            .ports
                            .iter()
                            .filter_map(|p| {
                                draft
                                    .resources
                                    .iter()
                                    .find(|r| r.data_type == p.data_type)
                                    .map(|r| (p.name.clone(), r.name.clone()))
                            })
                            .collect();
                        let node = SystemNode {
                            id: id.clone(),
                            module: module.clone(),
                            params: default_system_params(
                                modules,
                                &module,
                                update_source.as_deref(),
                            ),
                            bindings,
                            after: vec![],
                        };
                        if let Some(stage) = draft.stages.last_mut() {
                            stage.nodes.push(node);
                        } else {
                            draft.stages.push(SystemStage {
                                name: "Stage 1".into(),
                                nodes: vec![node],
                            });
                        }
                        self.positions.insert(id, position);
                        moved = true;
                    }
                }
                CanvasAction::DeleteSelection {
                    nodes: selected,
                    edges: removed,
                } => {
                    for i in removed {
                        if let Some(edge) = edges.get(i)
                            && let Some(node) = draft
                                .stages
                                .iter_mut()
                                .flat_map(|s| &mut s.nodes)
                                .find(|n| n.id == edge.to_node)
                        {
                            node.bindings.remove(&edge.to_port);
                        }
                    }
                    remove_execution_nodes(&mut draft, &selected.into_iter().collect());
                }
                CanvasAction::Move(id, pos) => {
                    self.positions.insert(id, pos);
                    moved = true;
                }
                CanvasAction::Connect {
                    from_node,
                    from_port,
                    to_node,
                    to_port,
                } => {
                    if let Err(e) = connect_pins(
                        &mut draft, registry, &from_node, &from_port, &to_node, &to_port,
                    ) {
                        self.error = Some(e);
                    }
                }
                CanvasAction::DeleteEdge(i) => {
                    if let Some(edge) = edges.get(i)
                        && let Some(node) = draft
                            .stages
                            .iter_mut()
                            .flat_map(|s| &mut s.nodes)
                            .find(|n| n.id == edge.to_node)
                    {
                        node.bindings.remove(&edge.to_port);
                    }
                }
                _ => {}
            }
        }
        if moved && let Err(e) = save_positions(root, &self.positions) {
            self.error = Some(e);
        }
        if draft != before && !self.graph_text_dirty {
            self.graph_text = serde_json::to_string_pretty(&draft).unwrap_or_default();
        }
        if params_changed || draft != before || self.graph_text_dirty {
            self.cancel_graph_apply();
        }
        self.graph_draft = Some(draft.clone());
        if discard {
            self.discard_graph_draft();
            return false;
        }
        if let Some(e) = &self.error {
            ui.colored_label(Color32::LIGHT_RED, e);
        }
        if !apply || self.has_unloaded_graph_text() {
            return false;
        }
        let mut candidate = document.clone();
        candidate.game.as_mut().unwrap().execution = draft;
        let game = candidate.game.as_ref().unwrap();
        if let Err(e) = game.validate_with_registry(registry).and_then(|()| {
            validate_update_sources(&game.execution, modules, &candidate.custom_sources)
        }) {
            self.error = Some(format!("Draft rejected; saved graph unchanged: {e}"));
            return false;
        }
        // The installed registry is broader than this project's offered
        // library. Reject an unavailable system before either Apply branch
        // can replace authored data or request background preparation.
        if candidate.engine_profile.is_some()
            && let Err(error) = module_engine_project::EngineProfile::from_document(&candidate)
                .and_then(|profile| profile.validate_document(&candidate, &composition))
        {
            self.error = Some(format!("Draft rejected; saved graph unchanged: {error}"));
            return false;
        }
        if self.deferred_preparation {
            // The document owner checks policy and starts the request in this
            // frame. Neither a queued job nor a valid draft is an acceptance.
            self.graph_request = Some(Box::new(candidate));
            return false;
        }
        let compile = self.compile_root.clone();
        let backend = match self
            .backend_root
            .clone()
            .map(Ok)
            .unwrap_or_else(|| game_host::backend_root_for(root, compile.as_deref()))
        {
            Ok(backend) => backend,
            Err(error) => {
                self.error = Some(error);
                return false;
            }
        };
        let mut runtime_document = candidate.clone();
        if runtime_document
            .game
            .as_ref()
            .is_some_and(|g| g.scenes.contains_key(&self.scene))
        {
            runtime_document.game.as_mut().unwrap().entry_scene = self.scene.clone();
        }
        match crate::game_host::new_at_with_store(
            runtime_document.clone(),
            root,
            &backend,
            compile.as_deref(),
            kind,
            self.programs.clone(),
        ) {
            Ok(mut host) => {
                let changed = candidate.game != document.game;
                document.game = candidate.game;
                host.set_services_enabled(false);
                self.preview_document =
                    Some(Self::initial_preview_document(&host, runtime_document));
                self.preview_host = Some(host);
                self.host = None;
                self.texture = None;
                self.gpu_texture = Default::default();
                self.displayed_camera = None;
                self.displayed_settings.clear();
                self.graph_draft = None;
                self.graph_text_dirty = false;
                self.error = None;
                changed
            }
            Err(e) => {
                self.error = Some(format!(
                    "Draft execution rejected; previous runtime retained: {e}"
                ));
                false
            }
        }
    }
}
struct ComponentEditorContext<'a> {
    modules: &'a BTreeSet<String>,
    components: &'a BTreeSet<String>,
    entities: &'a [GameEntity],
    manifest: &'a module_engine_project::AssetManifest,
}

fn component_editor(
    ui: &mut egui::Ui,
    schema: &ComponentSchema,
    component: &mut Value,
    attached: &BTreeSet<String>,
    context: &ComponentEditorContext<'_>,
) -> bool {
    let mut edited = false;
    if schema.fields.is_empty() {
        ui.label("Marker component (no fields)");
    }
    for field in &schema.fields {
        if !field
            .requires_modules
            .iter()
            .all(|id| context.modules.contains(id))
            || !field
                .requires_components
                .iter()
                .all(|id| attached.contains(id) && context.components.contains(id))
        {
            continue;
        }
        let Some(path) = schema.field_path(field) else {
            continue;
        };
        let mut value = component_field(component, path)
            .unwrap_or(&field.default)
            .clone();
        let changed = reference_editor(ui, field, &mut value, context).unwrap_or_else(|| {
            crate::app::properties::value_editor(
                ui,
                &field.id,
                &field.label,
                &field.value_type,
                &mut value,
            )
        });
        if changed {
            match set_component_field(component, path, value.clone()) {
                Ok(()) => edited = true,
                Err(error) => {
                    ui.colored_label(Color32::LIGHT_RED, error);
                }
            }
        }
        if let Err(error) = field.value_type.validate(&value) {
            ui.colored_label(Color32::LIGHT_RED, error);
        }
    }
    edited
}

fn object_reference_choices(
    entities: &[GameEntity],
    required: &[String],
    active: &BTreeSet<String>,
) -> Vec<u64> {
    if required.iter().any(|id| !active.contains(id)) {
        return vec![];
    }
    entities
        .iter()
        .filter(|entity| required.iter().all(|id| entity.components.contains_key(id)))
        .map(|entity| entity.object.id)
        .collect()
}

fn asset_reference_choices(
    manifest: &module_engine_project::AssetManifest,
    kinds: &[String],
) -> Vec<(String, String)> {
    manifest
        .assets
        .iter()
        .filter(|(_, entry)| {
            kinds.is_empty()
                || Path::new(&entry.path)
                    .extension()
                    .and_then(|s| s.to_str())
                    .is_some_and(|extension| {
                        kinds
                            .iter()
                            .any(|kind| kind.eq_ignore_ascii_case(extension))
                    })
        })
        .map(|(id, entry)| (format!("asset://{id}"), entry.path.clone()))
        .collect()
}

fn reference_editor(
    ui: &mut egui::Ui,
    field: &PropertySchema,
    value: &mut Value,
    context: &ComponentEditorContext<'_>,
) -> Option<bool> {
    match &field.value_type {
        PropertyType::ObjectReference {
            required_components,
            optional,
        } => {
            let choices =
                object_reference_choices(context.entities, required_components, context.components);
            let before = value.clone();
            ui.push_id(&field.id, |ui| {
                ui.horizontal(|ui| {
                    ui.label(&field.label);
                    let selected = value.as_u64().map_or_else(
                        || {
                            if *optional {
                                "None".into()
                            } else {
                                "Choose object".into()
                            }
                        },
                        |id| {
                            if choices.contains(&id) {
                                format!("Object {id}")
                            } else {
                                format!("Unavailable object {id}")
                            }
                        },
                    );
                    egui::ComboBox::from_id_salt("reference")
                        .selected_text(selected)
                        .show_ui(ui, |ui| {
                            if *optional {
                                ui.selectable_value(value, Value::Null, "None");
                            }
                            for id in choices {
                                ui.selectable_value(value, json!(id), format!("Object {id}"));
                            }
                        });
                })
            });
            Some(*value != before)
        }
        PropertyType::AssetReference { kinds, optional } => {
            let choices = asset_reference_choices(context.manifest, kinds);
            let before = value.clone();
            let response = ui
                .push_id(&field.id, |ui| {
                    ui.horizontal(|ui| {
                        ui.label(&field.label);
                        let selected = value.as_str().map_or_else(
                            || {
                                if *optional {
                                    "None".into()
                                } else {
                                    "Choose asset".into()
                                }
                            },
                            |reference| {
                                choices
                                    .iter()
                                    .find(|(id, _)| id == reference)
                                    .map_or_else(|| reference.to_owned(), |(_, path)| path.clone())
                            },
                        );
                        egui::ComboBox::from_id_salt("reference")
                            .selected_text(selected)
                            .show_ui(ui, |ui| {
                                if *optional {
                                    ui.selectable_value(value, Value::Null, "None");
                                }
                                for (reference, path) in &choices {
                                    ui.selectable_value(value, json!(reference), path);
                                }
                            });
                    })
                })
                .inner
                .response;
            if let Some(payload) = response.dnd_release_payload::<crate::assets_ui::AssetDrag>()
                && choices
                    .iter()
                    .any(|(reference, _)| reference == &payload.reference)
            {
                *value = json!(payload.reference);
            }
            Some(*value != before)
        }
        _ => None,
    }
}
fn merge_view_input(current: &mut GameInput, next: GameInput, active: bool) {
    if !active {
        return;
    }
    if current.restart || next.restart {
        *current = GameInput {
            restart: true,
            ..Default::default()
        };
        return;
    }
    let mut actions = current.actions.clone();
    actions.extend(next.actions.iter().cloned());
    // A second visible pane may update held values after the pane that saw a
    // press. Retain that occurrence's captured context until a new press
    // explicitly supplies replacement context for the same keys.
    let mut action_values = if current.actions.is_empty() {
        BTreeMap::new()
    } else {
        current.action_values.clone()
    };
    if !next.actions.is_empty() {
        action_values.extend(
            next.action_values
                .iter()
                .map(|(key, value)| (key.clone(), value.clone())),
        );
    }
    let restart = current.restart || next.restart;
    *current = next;
    current.actions = actions;
    current.action_values = action_values;
    current.restart = restart;
}
fn unique_name<'a>(base: &str, existing: impl IntoIterator<Item = &'a str>) -> String {
    let names = existing.into_iter().collect::<BTreeSet<_>>();
    (1..)
        .map(|i| format!("{base}-{i}"))
        .find(|name| !names.contains(name.as_str()))
        .unwrap()
}
#[cfg(test)]
fn create_scene(
    game: &mut GameProject,
    source: &str,
    name: &str,
    duplicate: bool,
) -> Result<String, String> {
    let id = if name.trim().is_empty() {
        unique_name("scene", game.scenes.keys().map(String::as_str))
    } else {
        name.trim().to_owned()
    };
    if game.scenes.contains_key(&id) {
        return Err("Scene name already exists".into());
    }
    let mut scene = if duplicate {
        game.scenes
            .get(source)
            .ok_or("Source scene missing")?
            .clone()
    } else {
        AuthoredScene::default()
    };
    scene.name = id.clone();
    game.scenes.insert(id.clone(), scene);
    Ok(id)
}
pub(crate) fn next_object_id(scene: &AuthoredScene) -> Result<u64, String> {
    scene
        .objects
        .iter()
        .map(|o| o.object.id)
        .max()
        .unwrap_or(0)
        .checked_add(1)
        .ok_or_else(|| "Object ID space exhausted".into())
}
pub(crate) fn delete_object(scene: &mut AuthoredScene, id: u64) {
    let mut removed = BTreeSet::from([id]);
    loop {
        let count = removed.len();
        for o in &scene.objects {
            if o.object.parent.is_some_and(|p| removed.contains(&p)) {
                removed.insert(o.object.id);
            }
        }
        if count == removed.len() {
            break;
        }
    }
    scene.objects.retain(|o| !removed.contains(&o.object.id));
    for o in &mut scene.objects {
        o.references.retain(|_, id| !removed.contains(id));
    }
}
fn create_template(
    game: &mut GameProject,
    scene: &str,
    entity: &GameEntity,
    name: &str,
) -> Result<String, String> {
    let id = entity.object.id;
    if !game
        .scenes
        .get(scene)
        .is_some_and(|scene| scene.objects.iter().any(|object| object.object.id == id))
    {
        return Err("Selected object missing".into());
    }
    let name = if name.trim().is_empty() {
        unique_name("template", game.prefabs.keys().map(String::as_str))
    } else {
        name.trim().to_owned()
    };
    if game.prefabs.contains_key(&name) {
        return Err("Template name already exists".into());
    }
    game.prefabs.insert(
        name.clone(),
        Prefab {
            color: entity.object.color,
            components: entity.components.clone(),
        },
    );
    let object = game
        .scenes
        .get_mut(scene)
        .unwrap()
        .objects
        .iter_mut()
        .find(|o| o.object.id == id)
        .unwrap();
    object.prefab = Some(name.clone());
    object.components.clear();
    object.overrides.clear();
    Ok(name)
}
fn component_attachments(object: &AuthoredObject, prefab: Option<&Prefab>) -> BTreeSet<String> {
    object
        .components
        .keys()
        .chain(prefab.into_iter().flat_map(|p| p.components.keys()))
        .cloned()
        .collect()
}
fn component_origin(object: &AuthoredObject, prefab: Option<&Prefab>, name: &str) -> &'static str {
    if !prefab.is_some_and(|p| p.components.contains_key(name)) {
        return "Local component";
    }
    let attachments = component_attachments(object, prefab);
    let overrides = object.overrides.keys().any(|key| {
        component_override_owner(key, attachments.iter().map(String::as_str)) == Some(name)
    });
    match (object.components.contains_key(name), overrides) {
        (false, false) => "Inherited from linked template",
        (true, false) => "Linked template · local component data",
        (false, true) => "Linked template · local overrides",
        (true, true) => "Linked template · local data and overrides",
    }
}
fn reset_component(object: &mut AuthoredObject, prefab: Option<&Prefab>, name: &str) {
    let attachments = component_attachments(object, prefab);
    object.components.remove(name);
    object.overrides.retain(|key, _| {
        component_override_owner(key, attachments.iter().map(String::as_str)) != Some(name)
    });
}
fn link_template(
    object: &mut AuthoredObject,
    resolved: &GameEntity,
    templates: &BTreeMap<String, Prefab>,
) {
    let Some(template) = object.prefab.as_ref().and_then(|n| templates.get(n)) else {
        object.object.color = resolved.object.color;
        object.components = resolved.components.clone();
        object.overrides.clear();
        return;
    };
    // Keep explicit instance data when a new template lacks an overridden field.
    let overrides = object.overrides.clone();
    for (path, value) in overrides {
        if path == "color" {
            continue;
        }
        let Some(component) =
            component_override_owner(&path, resolved.components.keys().map(String::as_str))
        else {
            continue;
        };
        let field = &path[component.len() + 1..];
        let mut base = template
            .components
            .get(component)
            .cloned()
            .unwrap_or_else(|| json!({}));
        if let Some(local) = object.components.get(component) {
            if let (Some(base), Some(local)) = (base.as_object_mut(), local.as_object()) {
                base.extend(local.clone());
            } else {
                base = local.clone();
            }
        }
        let exists = component_field(&base, field).is_some();
        if !exists {
            let local = object
                .components
                .entry(component.to_owned())
                .or_insert_with(|| {
                    resolved
                        .components
                        .get(component)
                        .cloned()
                        .unwrap_or_else(|| json!({}))
                });
            put_field(local, field, value);
            object.overrides.remove(&path);
        }
    }
}
fn component_value(object: &AuthoredObject, prefab: Option<&Prefab>, name: &str) -> Value {
    let mut value = prefab
        .and_then(|p| p.components.get(name))
        .cloned()
        .unwrap_or_else(|| json!({}));
    if let Some(local) = object.components.get(name) {
        if let (Some(base), Some(fields)) = (value.as_object_mut(), local.as_object()) {
            base.extend(fields.clone());
        } else {
            value = local.clone();
        }
    }
    let attachments = component_attachments(object, prefab);
    for (path, field) in &object.overrides {
        if component_override_owner(path, attachments.iter().map(String::as_str)) == Some(name) {
            let path = &path[name.len() + 1..];
            put_field(&mut value, path, field.clone());
        }
    }
    value
}
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord)]
enum ComponentValueSegment {
    Member(String),
    Index(usize),
}
fn value_leaves(
    value: &Value,
    prefix: &mut Vec<ComponentValueSegment>,
    result: &mut BTreeMap<Vec<ComponentValueSegment>, Value>,
) {
    if let Value::Object(fields) = value
        && !fields.is_empty()
    {
        for (field, v) in fields {
            prefix.push(ComponentValueSegment::Member(field.clone()));
            value_leaves(v, prefix, result);
            prefix.pop();
        }
    } else if let Value::Array(values) = value
        && !values.is_empty()
    {
        for (index, value) in values.iter().enumerate() {
            prefix.push(ComponentValueSegment::Index(index));
            value_leaves(value, prefix, result);
            prefix.pop();
        }
    } else {
        result.insert(prefix.clone(), value.clone());
    }
}
fn override_field_path(segments: &[ComponentValueSegment]) -> Option<String> {
    let mut fields = Vec::with_capacity(segments.len());
    for segment in segments {
        fields.push(match segment {
            ComponentValueSegment::Member(field) if !field.is_empty() && !field.contains('.') => {
                field.clone()
            }
            ComponentValueSegment::Index(index) => index.to_string(),
            _ => return None,
        });
    }
    (!fields.is_empty()).then(|| fields.join("."))
}
fn put_field(value: &mut Value, path: &str, new: Value) {
    let (head, tail) = path
        .split_once('.')
        .map_or((path, None), |(h, t)| (h, Some(t)));
    if let Value::Array(values) = value {
        let Ok(index) = head.parse::<usize>() else {
            return;
        };
        if index > 65535 {
            return;
        }
        values.resize_with(values.len().max(index + 1), || Value::Null);
        if let Some(tail) = tail {
            if values[index].is_null() {
                values[index] = if tail
                    .split('.')
                    .next()
                    .is_some_and(|part| part.parse::<usize>().is_ok())
                {
                    json!([])
                } else {
                    json!({})
                };
            }
            put_field(&mut values[index], tail, new);
        } else {
            values[index] = new;
        }
    } else {
        if !value.is_object() {
            *value = json!({});
        }
        if let Some(tail) = tail {
            let child = value
                .as_object_mut()
                .unwrap()
                .entry(head)
                .or_insert_with(|| {
                    if tail
                        .split('.')
                        .next()
                        .is_some_and(|part| part.parse::<usize>().is_ok())
                    {
                        json!([])
                    } else {
                        json!({})
                    }
                });
            put_field(child, tail, new);
        } else {
            value.as_object_mut().unwrap().insert(head.into(), new);
        }
    }
}
fn apply_component(object: &mut AuthoredObject, prefab: Option<&Prefab>, name: &str, value: Value) {
    apply_component_with_defaults(object, prefab, name, value, None);
}
fn apply_component_with_defaults(
    object: &mut AuthoredObject,
    prefab: Option<&Prefab>,
    name: &str,
    value: Value,
    schema_defaults: Option<&Value>,
) {
    let mut attachments = component_attachments(object, prefab);
    attachments.insert(name.into());
    reset_component(object, prefab, name);
    let Some(base) = prefab.and_then(|p| p.components.get(name)) else {
        object.components.insert(name.into(), value);
        return;
    };
    // Scene resolution fills schema defaults before applying instance overrides.
    // Comparing only with the raw prefab invents local fields for unchanged
    // defaults; a partial local aggregate would then replace the prefab's whole
    // aggregate at the authored shallow-merge boundary.
    let mut inherited = base.clone();
    if let Some(defaults) = schema_defaults {
        merge_component_defaults(&mut inherited, defaults);
    }
    let mut defaults = BTreeMap::new();
    let mut edited = BTreeMap::new();
    value_leaves(&inherited, &mut vec![], &mut defaults);
    value_leaves(&value, &mut vec![], &mut edited);
    let mut local = json!({});
    for (segments, edited_value) in edited {
        // Equality precedes ownership: unchanged inherited opaque data must not
        // become local merely because a longer component owns its dot namespace.
        if same_component_json(defaults.get(&segments), Some(&edited_value)) {
            continue;
        }
        if defaults.contains_key(&segments)
            && let Some(field) = override_field_path(&segments)
        {
            let path = format!("{name}.{field}");
            if component_override_owner(&path, attachments.iter().map(String::as_str)) == Some(name)
            {
                object.overrides.insert(path, edited_value);
                continue;
            }
        }
        // Save-format dot paths cannot express literal dots/empty keys, and a
        // longer attachment may own an otherwise valid path. Copy the original
        // top-level member exactly; reconstructing its leaves would rename keys
        // or turn numeric object members into sparse array indices. Its whole
        // aggregate also preserves siblings at the authored shallow-merge boundary.
        let Some(ComponentValueSegment::Member(field)) = segments.first() else {
            object.components.insert(name.into(), value);
            return;
        };
        local
            .as_object_mut()
            .unwrap()
            .entry(field.clone())
            .or_insert_with(|| value.as_object().unwrap()[field].clone());
    }
    if local.as_object().is_some_and(|m| !m.is_empty()) {
        object.components.insert(name.into(), local);
    }
}
fn apply_raw_object(object: &mut AuthoredObject, text: &str) -> Result<(), String> {
    let value: Value = module_engine_project::parse_authored_json(text)?;
    let components = serde_json::from_value(value["components"].clone())
        .map_err(|_| "components must be a map")?;
    let overrides = serde_json::from_value(value["overrides"].clone())
        .map_err(|_| "overrides must be a map")?;
    let references = serde_json::from_value(value["references"].clone())
        .map_err(|_| "references must be an ID map")?;
    object.components = components;
    object.overrides = overrides;
    object.references = references;
    Ok(())
}
fn asset_kind(path: &str) -> Option<&'static str> {
    match Path::new(path)
        .extension()?
        .to_str()?
        .to_lowercase()
        .as_str()
    {
        "gltf" | "glb" => Some("model"),
        "png" | "jpg" | "jpeg" => Some("texture"),
        _ => None,
    }
}
#[cfg(test)]
fn attach_asset(
    object: &mut AuthoredObject,
    prefab: Option<&Prefab>,
    path: &str,
) -> Result<(), String> {
    attach_resource(
        object,
        prefab,
        path,
        asset_kind(path).ok_or("Choose model or texture")?,
    )
}
/// Reuse a source only when the authored schedule identifies it unambiguously.
fn sole_update_source(
    game: &module_engine_core::GameProject,
    modules: &ModuleRegistry,
    sources: &std::collections::BTreeMap<String, String>,
) -> Option<String> {
    let ids: std::collections::BTreeSet<_> =
        game_host::script_ids(game, modules).into_iter().collect();
    if ids.len() == 1 {
        ids.into_iter().next().filter(|id| sources.contains_key(id))
    } else {
        None
    }
}

fn default_system_params(modules: &ModuleRegistry, module: &str, source: Option<&str>) -> Value {
    if modules.script_mode(module) == Some(ScriptMode::Update)
        && let Some(source) = source
    {
        return json!({ "source_id": source });
    }
    json!({})
}

/// Validate the source binding before committing even a deferred Apply.
pub(super) fn validate_update_sources(
    execution: &ExecutionGraph,
    modules: &ModuleRegistry,
    sources: &std::collections::BTreeMap<String, String>,
) -> Result<(), String> {
    for node in execution.stages.iter().flat_map(|stage| &stage.nodes) {
        if modules.script_mode(&node.module) == Some(ScriptMode::Update) {
            let id = node
                .params
                .get("source_id")
                .and_then(Value::as_str)
                .filter(|id| !id.trim().is_empty())
                .ok_or_else(|| format!("Update system '{}': choose a source_id", node.id))?;
            if !sources.contains_key(id) {
                return Err(format!(
                    "Update system '{}': source '{id}' is missing",
                    node.id
                ));
            }
        }
    }
    Ok(())
}

pub(crate) fn attach_resource(
    object: &mut AuthoredObject,
    prefab: Option<&Prefab>,
    path: &str,
    kind: &str,
) -> Result<(), String> {
    match Some(kind) {
        Some("model") => {
            let mut mesh = component_value(object, prefab, "mesh");
            if !mesh.is_object() {
                return Err("Mesh component must be an object".into());
            }
            mesh["path"] = json!(path);
            apply_component(object, prefab, "mesh", mesh);
        }
        Some("texture") => {
            let mut material = component_value(object, prefab, "material");
            if !material.is_object() {
                return Err("Material component must be an object".into());
            }
            if material.get("base_color").is_none() {
                material["base_color"] = json!([1., 1., 1., 1.]);
            }
            material["base_color_texture"] = json!(path);
            apply_component(object, prefab, "material", material);
        }
        _ => return Err("Select a static model or PNG/JPEG texture".into()),
    }
    Ok(())
}
fn move_item<T>(items: &mut [T], index: usize, down: bool) {
    let next = if down {
        index.checked_add(1)
    } else {
        index.checked_sub(1)
    };
    if let Some(next) = next
        && next < items.len()
    {
        items.swap(index, next);
    }
}
fn linear_after(graph: &mut ExecutionGraph) {
    let mut previous = None;
    for node in graph.stages.iter_mut().flat_map(|s| &mut s.nodes) {
        node.after = previous.into_iter().collect();
        previous = Some(node.id.clone());
    }
}
fn positions_path(root: &Path) -> PathBuf {
    root.join(".user/full/game-systems-positions.json")
}
fn save_positions(root: &Path, positions: &BTreeMap<String, [f32; 2]>) -> Result<(), String> {
    let path = positions_path(root);
    let parent = path.parent().unwrap();
    std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    if !parent
        .canonicalize()
        .map_err(|e| e.to_string())?
        .starts_with(root.canonicalize().map_err(|e| e.to_string())?)
    {
        return Err("Personal graph layout leaves package root".into());
    }
    std::fs::write(
        path,
        serde_json::to_vec_pretty(positions).map_err(|e| e.to_string())?,
    )
    .map_err(|e| e.to_string())
}
fn canvas_data(
    graph: &ExecutionGraph,
    registry: &SystemRegistry,
    positions: &mut BTreeMap<String, [f32; 2]>,
) -> (Vec<CanvasNode>, Vec<CanvasEdge>) {
    let mut nodes = vec![];
    let mut edges = vec![];
    let mut producers = BTreeMap::<String, (String, String)>::new();
    for (i, r) in graph.resources.iter().filter(|r| r.external).enumerate() {
        let id = format!("external-resource::{}", r.name);
        nodes.push(CanvasNode {
            id: id.clone(),
            label: r.name.clone(),
            subtitle: format!("External {}", r.data_type),
            position: *positions
                .entry(id.clone())
                .or_insert([10., i as f32 * 125.]),
            inputs: vec![],
            outputs: vec![CanvasPort {
                name: r.name.clone(),
                data_type: r.data_type.clone(),
            }],
            expandable: false,
            opaque: false,
        });
        producers.insert(r.name.clone(), (id, r.name.clone()));
    }
    for (i, (stage, node)) in graph
        .stages
        .iter()
        .flat_map(|s| s.nodes.iter().map(move |n| (&s.name, n)))
        .enumerate()
    {
        let Some(d) = registry.descriptor(&node.module) else {
            continue;
        };
        let mut inputs = vec![];
        let mut outputs = vec![];
        for port in &d.ports {
            let visual = CanvasPort {
                name: port.name.clone(),
                data_type: port.data_type.clone(),
            };
            if port.access != ResourceAccess::Write {
                inputs.push(visual.clone());
                if let Some(resource) = node.bindings.get(&port.name)
                    && let Some((from, from_port)) = producers.get(resource)
                {
                    edges.push(CanvasEdge {
                        from_node: from.clone(),
                        from_port: from_port.clone(),
                        to_node: node.id.clone(),
                        to_port: port.name.clone(),
                    });
                }
            }
            if port.access != ResourceAccess::Read {
                outputs.push(visual);
                if let Some(resource) = node.bindings.get(&port.name) {
                    producers.insert(resource.clone(), (node.id.clone(), port.name.clone()));
                }
            }
        }
        nodes.push(CanvasNode {
            id: node.id.clone(),
            label: stage.clone(),
            subtitle: node.module.clone(),
            position: *positions
                .entry(node.id.clone())
                .or_insert([250. + (i % 4) as f32 * 245., 30. + (i / 4) as f32 * 230.]),
            inputs,
            outputs,
            expandable: false,
            opaque: false,
        });
    }
    (nodes, edges)
}
fn connect_pins(
    graph: &mut ExecutionGraph,
    registry: &SystemRegistry,
    from: &str,
    output: &str,
    to: &str,
    input: &str,
) -> Result<(), String> {
    if !from.starts_with("external-resource::") {
        let order = graph
            .stages
            .iter()
            .flat_map(|s| &s.nodes)
            .map(|n| n.id.as_str())
            .collect::<Vec<_>>();
        let source = order
            .iter()
            .position(|id| *id == from)
            .ok_or("Missing source node")?;
        let target = order
            .iter()
            .position(|id| *id == to)
            .ok_or("Missing target node")?;
        if source >= target {
            return Err("Output must precede input in the displayed execution order".into());
        }
    }
    let (resource, data_type) = if let Some(name) = from.strip_prefix("external-resource::") {
        let r = graph
            .resources
            .iter()
            .find(|r| r.name == name && r.external)
            .ok_or("Missing external resource")?;
        if output != name {
            return Err("Missing external output pin".into());
        }
        (name.to_owned(), r.data_type.clone())
    } else {
        let n = graph
            .stages
            .iter()
            .flat_map(|s| &s.nodes)
            .find(|n| n.id == from)
            .ok_or("Missing source node")?;
        let p = registry
            .descriptor(&n.module)
            .and_then(|d| {
                d.ports
                    .iter()
                    .find(|p| p.name == output && p.access != ResourceAccess::Read)
            })
            .ok_or("Missing output port")?;
        (
            n.bindings
                .get(output)
                .ok_or("Output port has no resource binding")?
                .clone(),
            p.data_type.clone(),
        )
    };
    let n = graph
        .stages
        .iter_mut()
        .flat_map(|s| &mut s.nodes)
        .find(|n| n.id == to)
        .ok_or("Missing target node")?;
    let p = registry
        .descriptor(&n.module)
        .and_then(|d| {
            d.ports
                .iter()
                .find(|p| p.name == input && p.access != ResourceAccess::Write)
        })
        .ok_or("Missing input port")?;
    if p.data_type != data_type {
        return Err(format!(
            "Pin type mismatch: {data_type} versus {}",
            p.data_type
        ));
    }
    n.bindings.insert(input.into(), resource);
    Ok(())
}
#[cfg(test)]
mod tests {
    #[cfg(feature = "rust-prototype-observation")]
    include!("rust_prototype_p0.rs");
    fn game_pane_text(output: &egui::FullOutput) -> Vec<String> {
        output
            .shapes
            .iter()
            .filter_map(|shape| match &shape.shape {
                egui::Shape::Text(text) => Some(text.galley.text().into()),
                _ => None,
            })
            .collect()
    }

    fn g1_game_pane_fixture() -> (GraphDocument, GameWorkbench, PathBuf) {
        let root = crate::project::source_root().join("examples/crate-garden");
        let mut document = module_engine_core::demo_document(WorldKind::Ecs);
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
        document.custom_sources.clear();
        document.game = Some(module_engine_editor_composition::g1::project());
        let composition = CompositionContext::new(
            ModuleRegistry::builtin(),
            module_engine_editor_composition::g1::registry(),
        )
        .unwrap();
        composition
            .capture_lock(
                &document,
                ProfileIdentity::from_payload("fixture.game-pane", "1", &json!({})).unwrap(),
                None,
            )
            .unwrap()
            .apply_to(&mut document);
        let host = module_engine_host::GameHost::build(
            document.clone(),
            composition,
            module_engine_host::HostOptions {
                asset_root: root.clone(),
                backend_root: None,
                compile_root: None,
                render: module_engine_host::RenderMode::Graph,
                services: module_engine_host_services::HostServiceRegistry::new(),
                script_runtimes: module_engine_player::script_runtime_registry().unwrap(),
                services_enabled: false,
            },
            None,
        )
        .unwrap();
        let mut workbench = GameWorkbench::default();
        workbench.host = Some(host);
        workbench.game_document = Some(document.clone());
        (document, workbench, root)
    }

    #[test]
    fn preview_reuses_accepted_edits_and_keeps_legacy_input_distinct() {
        let (mut document, mut workbench, _) = g1_game_pane_fixture();
        let host = workbench.host.take().unwrap();
        let source = GameWorkbench::initial_preview_document(&host, document.clone());
        assert!(Arc::ptr_eq(&source, &host.shared_document()));
        let mut alternate = document.clone();
        alternate.root.nodes[0].label.push_str(" authoring input");
        let separate = GameWorkbench::initial_preview_document(&host, alternate.clone());
        assert_eq!(*separate, alternate);
        assert_ne!(*separate, *source);

        workbench.preview_host = Some(host);
        document.root.nodes[0].position[0] += 5.;
        workbench.restore_author_candidate(&document).unwrap();
        let accepted = workbench.preview_host.as_ref().unwrap().shared_document();
        assert!(Arc::ptr_eq(
            workbench.preview_document.as_ref().unwrap(),
            &accepted
        ));
        assert_eq!(*accepted, document);
        assert_ne!(*source, document);
        assert_eq!(workbench.game_document.as_ref(), Some(source.as_ref()));
    }

    #[test]
    fn stopped_game_pane_uses_author_preview_and_paused_play_retains_source_controls() {
        crate::requires_editor_vulkan!();
        for worker in [false, true] {
            let (mut document, mut workbench, root) = g1_game_pane_fixture();
            if worker {
                workbench.worker = Some(GameWorker::spawn(workbench.host.take().unwrap(), None));
                let deadline = std::time::Instant::now() + Duration::from_secs(5);
                while workbench.worker_snapshot.is_none() {
                    workbench.poll_worker();
                    assert!(std::time::Instant::now() < deadline);
                    std::thread::sleep(Duration::from_millis(1));
                }
            }
            let authored = document.clone();
            workbench.graph_text = "unsaved graph draft".into();
            workbench.graph_text_dirty = true;
            let context = egui::Context::default();
            let render = |workbench: &mut GameWorkbench, document: &mut GraphDocument| {
                let mut playing = false;
                let output = context.run_ui(
                    egui::RawInput {
                        screen_rect: Some(egui::Rect::from_min_size(
                            egui::Pos2::ZERO,
                            Vec2::new(640., 480.),
                        )),
                        ..Default::default()
                    },
                    |ui| {
                        workbench.scene_ui(ui, document, &root, None, WorldKind::Ecs, &mut playing);
                    },
                );
                let text = game_pane_text(&output);
                output.drop_without_applying_deltas();
                text
            };
            let stopped = render(&mut workbench, &mut document);
            assert!(
                stopped
                    .iter()
                    .any(|text| text == "Press Play to run the game")
            );
            assert!(!stopped.iter().any(|text| text.contains("LMB attack")
                || text == "Apply Rust"
                || text.contains("Game Custom is not ready")
                || text == "The garden is not ready"));
            assert!(!workbench.is_play_session());
            if worker {
                assert_eq!(workbench.worker_snapshot.as_ref().unwrap().state.tick, 0);
                assert!(
                    !workbench
                        .worker_snapshot
                        .as_ref()
                        .unwrap()
                        .state
                        .module_data
                        .contains_key(module_engine_editor_composition::g1::VIEW_KEY)
                );
                workbench.tick(0., true).unwrap();
                let deadline = std::time::Instant::now() + Duration::from_secs(5);
                while workbench.worker_snapshot.as_ref().unwrap().state.tick == 0 {
                    workbench.poll_worker();
                    assert!(std::time::Instant::now() < deadline);
                    std::thread::sleep(Duration::from_millis(1));
                }
                workbench.tick(0., false).unwrap();
                while workbench.worker_snapshot.as_ref().unwrap().playing {
                    workbench.poll_worker();
                    assert!(std::time::Instant::now() < deadline);
                    std::thread::sleep(Duration::from_millis(1));
                }
            } else {
                let host = workbench.host.as_mut().unwrap();
                assert_eq!(host.session.state().tick, 0);
                assert!(
                    !host
                        .session
                        .state()
                        .module_data
                        .contains_key(module_engine_editor_composition::g1::VIEW_KEY)
                );
                workbench.tick(1. / 60., true).unwrap();
                workbench.tick(0., false).unwrap();
            }
            assert!(workbench.play_session); // Editor Pause retains a real initialized Play copy.
            let paused = render(&mut workbench, &mut document);
            assert!(paused.iter().any(|text| text == "A LITTLE SPACE TO THINK"));
            assert!(
                !paused
                    .iter()
                    .any(|text| text == "Press Play to run the game")
            );
            assert_eq!(document, authored);
            assert_eq!(workbench.graph_text, "unsaved graph draft");
            assert!(workbench.graph_text_dirty);
            workbench.stop();
        }
    }

    /// Native host/Play tests exercise silent fixtures on platforms without
    /// a WAV endpoint. Production templates and audio contract tests retain
    /// their authored requests and explicit unsupported-service diagnostics.
    fn native_test_document() -> GraphDocument {
        let mut document = crate::game_host::demo_document();
        if !module_engine_host_services::WAV_PLAYBACK_SUPPORTED {
            document.game.as_mut().unwrap().audio_cues.clear();
        }
        document
    }

    #[test]
    #[ignore = "addressed native repeated Play measurement, not a new latency threshold"]
    fn repeated_play_records_first_accepted_control_frame_and_ui_intervals() {
        module_engine_script::requires_offline_sdk!();
        crate::requires_editor_vulkan!();
        let root = crate::project::source_root();
        let mut document = native_test_document();
        document.game.as_mut().unwrap().audio_cues.clear();
        let game = document.game.as_ref().unwrap();
        let player = game.scenes[&game.entry_scene]
            .objects
            .iter()
            .find(|entity| entity.components.contains_key("player"))
            .unwrap()
            .object
            .id;
        document.custom_sources.insert(
            "game-controller".into(),
            format!(
                r#"// module-engine-inputs: {{"resources":[]}}
// module-engine-state: {{"schema":"control.latency.v1","initial":{{"handled":false}}}}
fn update(ctx: &mut ScriptContext) {{
    if ctx.input["interact"].as_bool() == Some(true) {{
        ctx.state["handled"] = serde_json::json!(true);
        ctx.set_color({player}, [230, 60, 180, 255]);
    }}
}}
"#
            ),
        );
        let authored = serde_json::to_vec(&document).unwrap();
        let context = egui::Context::default();
        let mut workbench = GameWorkbench::default();
        Arc::get_mut(&mut workbench.programs)
            .unwrap()
            .enable_reuse_diagnostics();
        workbench.set_background_game(true, Some(&context));
        let mut samples = Vec::new();
        for phase in 0..6 {
            let before = workbench.program_store_stats();
            let start = std::time::Instant::now();
            workbench
                .ensure(&document, &root, Some(&root), WorldKind::Ecs)
                .unwrap();
            let mut callback_max = Duration::ZERO;
            let mut interval_max = Duration::ZERO;
            let mut previous_callback = start;
            let mut submitted = false;
            let mut controlled_tick = None;
            let mut callbacks = 0_u64;
            loop {
                let callback = std::time::Instant::now();
                interval_max = interval_max.max(callback.duration_since(previous_callback));
                previous_callback = callback;
                workbench.poll_preparation(&document).unwrap();
                if !submitted && workbench.game_snapshot().is_some() {
                    workbench.input = ArpgInput {
                        interact: true,
                        ..Default::default()
                    }
                    .into();
                    submitted = true;
                }
                workbench.tick(1. / 60., true).unwrap();
                let mut playing = true;
                workbench.begin_ui_frame();
                context
                    .run_ui(
                        egui::RawInput {
                            screen_rect: Some(egui::Rect::from_min_size(
                                egui::Pos2::ZERO,
                                Vec2::new(640., 480.),
                            )),
                            ..Default::default()
                        },
                        |ui| {
                            workbench.scene_ui(
                                ui,
                                &mut document,
                                &root,
                                Some(&root),
                                WorldKind::Ecs,
                                &mut playing,
                            );
                        },
                    )
                    .drop_without_applying_deltas();
                workbench.finish_ui_frame();
                callback_max = callback_max.max(callback.elapsed());
                callbacks += 1;
                if let Some(snapshot) = workbench.game_snapshot() {
                    assert!(snapshot.fault.is_none(), "{:?}", snapshot.fault);
                    if controlled_tick.is_none()
                        && snapshot.input_ack > 0
                        && snapshot
                            .custom
                            .iter()
                            .any(|instance| instance.state["handled"] == true)
                    {
                        controlled_tick = Some(snapshot.state.tick);
                    }
                    if controlled_tick.is_some_and(|tick| {
                        snapshot
                            .frame_tick
                            .is_some_and(|frame_tick| frame_tick >= tick)
                    }) && snapshot.frame.is_some()
                    {
                        break;
                    }
                }
                assert!(
                    start.elapsed() < Duration::from_secs(180),
                    "measurement watchdog: no accepted control frame"
                );
                std::thread::sleep(Duration::from_millis(1));
            }
            let after = workbench.program_store_stats();
            let sample = json!({"phase":phase,"cold":phase==0,"play_to_control_frame_ms":start.elapsed().as_secs_f64()*1000.,
                "max_ui_callback_ms":callback_max.as_secs_f64()*1000.,"max_callback_interval_ms":interval_max.as_secs_f64()*1000.,"callbacks":callbacks,
                "root_built":after.root_artifacts_built-before.root_artifacts_built,"root_fresh":after.root_artifacts_fresh-before.root_artifacts_fresh,
                "hits":after.program_hits-before.program_hits,"input_acknowledged":submitted,"controlled_tick":controlled_tick});
            eprintln!("native-control sample: {sample}");
            samples.push(sample);
            workbench.stop();
            assert_eq!(serde_json::to_vec(&document).unwrap(), authored);
        }
        eprintln!(
            "native-control series: {}",
            json!({"samples":samples,"scope":"automated egui callbacks, real background preparation/actor/IPC and offscreen completed frames; no OS input/scanout measurement"})
        );
    }

    #[test]
    #[ignore = "native cache acceptance: run the compiled test binary with the normal native loader environment"]
    fn scene_and_game_reuse_code_after_stop_with_independent_initial_state_and_workers() {
        module_engine_script::requires_offline_sdk!();
        crate::requires_editor_vulkan!();
        let root = crate::project::source_root();
        let mut document = native_test_document();
        document.custom_sources.insert(
            "game-controller".into(),
            r#"// module-engine-state: {"schema":"workbench.reuse.v1","initial":{"ticks":0,"pid":0}}
pub fn update(ctx: &mut ScriptContext) {
    ctx.state["ticks"] = serde_json::json!(ctx.state["ticks"].as_u64().unwrap() + 1);
    ctx.state["pid"] = serde_json::json!(std::process::id());
}
"#
            .into(),
        );
        let before = serde_json::to_vec(&document).unwrap();
        let mut workbench = GameWorkbench::default();
        Arc::get_mut(&mut workbench.programs)
            .expect("new workbench owns its program store")
            .enable_reuse_diagnostics();
        let programs = workbench.programs.clone();
        let changed_environment_keys = |left: &BTreeMap<_, _>, right: &BTreeMap<_, _>| {
            left.keys()
                .chain(right.keys())
                .filter(|key| left.get(*key) != right.get(*key))
                .cloned()
                .collect::<BTreeSet<_>>()
        };
        eprintln!("native-reuse phase: Game");
        let phase_started = std::time::Instant::now();
        let original_environment = std::env::vars_os().collect::<BTreeMap<_, _>>();
        workbench
            .ensure(&document, &root, Some(&root), WorldKind::Ecs)
            .unwrap();
        let game_programs = workbench.program_store_stats();
        eprintln!(
            "native-reuse wall: Game {} us",
            phase_started.elapsed().as_micros()
        );
        let game_environment = std::env::vars_os().collect::<BTreeMap<_, _>>();
        let old_slot = workbench.host.as_ref().unwrap().slots["game-controller"].clone();
        for _ in 0..4 {
            workbench.tick(0.02, true).unwrap();
        }
        let old_state = old_slot.lock().unwrap().state().unwrap();
        assert!(old_state["ticks"].as_u64().unwrap() > 0);
        let old_pid = old_state["pid"].as_u64().unwrap();
        assert_ne!(old_pid, 0);
        let before_scene = std::env::vars_os().collect::<BTreeMap<_, _>>();
        eprintln!(
            "native-reuse phase: Scene; after Game={game_programs:?}; changed env keys during Game init={:?}, before Scene={:?}",
            changed_environment_keys(&original_environment, &game_environment),
            changed_environment_keys(&game_environment, &before_scene),
        );
        let phase_started = std::time::Instant::now();
        workbench
            .ensure_preview(&document, &root, Some(&root), WorldKind::Ecs)
            .unwrap();
        eprintln!(
            "native-reuse wall: Scene {} us",
            phase_started.elapsed().as_micros()
        );
        let scene_programs = workbench.program_store_stats();
        let scene_environment = std::env::vars_os().collect::<BTreeMap<_, _>>();
        let preview_slot =
            workbench.preview_host.as_ref().unwrap().slots["game-controller"].clone();
        assert!(!Arc::ptr_eq(&old_slot, &preview_slot));
        let initial = json!({"ticks":0,"pid":0});
        assert_eq!(preview_slot.lock().unwrap().state().unwrap(), initial);
        eprintln!(
            "native-reuse phase: Stop; after Scene={scene_programs:?}; changed env keys during Scene init={:?}",
            changed_environment_keys(&before_scene, &scene_environment),
        );
        workbench.stop();
        assert!(Arc::ptr_eq(&programs, &workbench.programs));
        assert!(workbench.host.is_none());
        assert!(!workbench.is_play_session());
        let stopped_environment = std::env::vars_os().collect::<BTreeMap<_, _>>();
        assert!(scene_environment == stopped_environment);
        eprintln!("native-reuse phase: Game after Stop");
        let phase_started = std::time::Instant::now();
        workbench
            .ensure(&document, &root, Some(&root), WorldKind::Ecs)
            .unwrap();
        eprintln!(
            "native-reuse wall: Game after Stop {} us",
            phase_started.elapsed().as_micros()
        );
        let new_slot = workbench.host.as_ref().unwrap().slots["game-controller"].clone();
        assert!(!Arc::ptr_eq(&old_slot, &new_slot));
        assert!(!Arc::ptr_eq(&preview_slot, &new_slot));
        assert_eq!(new_slot.lock().unwrap().state().unwrap(), initial);
        assert_eq!(workbench.host.as_ref().unwrap().session.state().time, 0.);
        workbench.tick(0.02, true).unwrap();
        let new_state = new_slot.lock().unwrap().state().unwrap();
        assert!(new_state["ticks"].as_u64().unwrap() > 0);
        assert_ne!(new_state["pid"].as_u64().unwrap(), old_pid);
        assert_eq!(old_slot.lock().unwrap().state().unwrap(), old_state);
        assert_eq!(preview_slot.lock().unwrap().state().unwrap(), initial);
        assert_eq!(serde_json::to_vec(&document).unwrap(), before);
        let stats = workbench.program_store_stats();
        assert_eq!(game_programs.root_artifacts_built, 1);
        // Native graphics initialization can change the inherited environment
        // (Windows drivers may add a per-drive current-directory entry). That
        // is a different compile context, which must not be silently ignored.
        if original_environment == game_environment {
            assert_eq!(scene_programs.root_artifacts_built, 1);
            assert_eq!(scene_programs.program_hits, 1);
        } else {
            assert!(scene_programs.root_artifacts_built <= 2);
        }
        assert_eq!(
            stats.root_artifacts_built,
            scene_programs.root_artifacts_built,
            "after Game={game_programs:?}; after Scene={scene_programs:?}; after Stop/Game={stats:?}; changed env keys after Game={:?}, after Scene={:?}",
            changed_environment_keys(&original_environment, &game_environment),
            changed_environment_keys(&game_environment, &scene_environment)
        );
        assert!(
            stats.program_hits > scene_programs.program_hits,
            "program hits: {}",
            stats.program_hits
        );
        println!(
            "Workbench native reuse: after Game={game_programs:?}; after Scene={scene_programs:?}; after Stop/Game={stats:?}; changed environment keys after Game={:?}",
            changed_environment_keys(&original_environment, &game_environment)
        );
    }

    #[test]
    #[ignore = "latency acceptance: run explicitly without competing Rust/GPU setup"]
    fn interactive_game_ui_keeps_drawing_and_applying_rust_during_slow_ticks() {
        module_engine_script::requires_offline_sdk!();
        crate::requires_editor_vulkan!();
        fn diagnostic(workbench: &GameWorkbench, expected_source: &str) -> String {
            let requests: Vec<_> = workbench
                .worker_requests
                .iter()
                .map(|(id, request)| {
                    let kind = match request {
                        WorkerRequest::Document(_) => "document",
                        WorkerRequest::Custom(_) => "custom",
                        WorkerRequest::Restart => "restart",
                    };
                    (*id, kind)
                })
                .collect();
            let snapshot = workbench.game_snapshot().map(|snapshot| {
                (
                    snapshot.actor_id,
                    snapshot.epoch,
                    snapshot.sequence,
                    snapshot.state.tick,
                    snapshot.playing,
                    snapshot.fault.clone(),
                    snapshot.preparation_error.clone(),
                    snapshot
                        .custom
                        .iter()
                        .map(|instance| {
                            (
                                instance.instance.clone(),
                                instance.source_id.clone(),
                                instance.source == expected_source,
                                instance.source.len(),
                                instance.state.clone(),
                            )
                        })
                        .collect::<Vec<_>>(),
                )
            });
            format!(
                "pending={:?}, custom_errors={:?}, requests={requests:?}, queued_commands={}, queued_inputs={}, error={:?}, snapshot(actor,epoch,sequence,tick,playing,fault,preparation,instances)={snapshot:?}",
                workbench.pending.as_ref().map(|(id, _)| id),
                workbench.custom_errors,
                workbench.worker_commands.len(),
                workbench.worker_inputs.len(),
                workbench.error
            )
        }
        let root = crate::project::source_root();
        let id = "game-controller";
        let nonce = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let marker = root.join(format!(
            ".work/game-ui-worker-{}-{nonce}.marker",
            std::process::id()
        ));
        let source = format!(
            "// module-engine-state: {{\"schema\":\"async.ui\",\"initial\":{{\"ticks\":0,\"live\":false}}}}\nfn update(ctx: &mut ScriptContext) {{ std::fs::write({:?}, b\"tick\").unwrap(); ctx.state[\"live\"] = serde_json::json!(false); ctx.state[\"ticks\"] = serde_json::json!(ctx.state[\"ticks\"].as_u64().unwrap()+1); }}",
            marker.to_string_lossy()
        );
        let mut document = native_test_document();
        document.custom_sources.insert(id.into(), source.clone());
        let kind = game_host::world_kind(&document).unwrap();
        let ctx = egui::Context::default();
        let mut workbench = GameWorkbench::default();
        workbench.set_background_game(true, Some(&ctx));
        // Hold the Host before its second Custom exchange, outside the real
        // worker's unchanged 150 ms deadline. The first exchange proves IPC.
        use std::sync::{Condvar, Mutex};
        struct Gate(Arc<(Mutex<bool>, Condvar)>);
        impl Gate {
            fn release(&self) {
                *self.0.0.lock().unwrap() = true;
                self.0.1.notify_all();
            }
        }
        impl Drop for Gate {
            fn drop(&mut self) {
                self.release();
            }
        }
        struct HeldHostStep {
            calls: usize,
            gate: Arc<(Mutex<bool>, Condvar)>,
            entered: mpsc::Sender<()>,
        }
        impl ExecutableSystem for HeldHostStep {
            fn step(&mut self, _: &mut SystemContext<'_>, _: &mut Value) -> Result<(), String> {
                self.calls += 1;
                if self.calls == 2 {
                    self.entered.send(()).map_err(|error| error.to_string())?;
                    let (released, _) = self
                        .gate
                        .1
                        .wait_timeout_while(
                            self.gate.0.lock().unwrap(),
                            Duration::from_secs(180),
                            |released| !*released,
                        )
                        .unwrap();
                    if !*released {
                        return Err("UI fixture Host gate was not released".into());
                    }
                }
                Ok(())
            }
        }
        let gate = Gate(Arc::new((Mutex::new(false), Condvar::new())));
        let (entered, held) = mpsc::channel();
        let step_gate = gate.0.clone();
        let mut composition = crate::host::composition_at(&root).unwrap();
        composition
            .modules
            .register_module(ModuleDescriptor {
                id: "fixture.ui_hold".into(),
                label: "Held Host step".into(),
                description: "Test-only Host gate outside Custom exchange".into(),
                inputs: vec![],
                outputs: vec![],
                properties: vec![],
                roles: vec![],
            })
            .unwrap();
        composition
            .systems
            .register(
                SystemDescriptor {
                    id: "fixture.ui_hold".into(),
                    state_schema: "fixture.ui_hold/1".into(),
                    ports: vec![],
                    components: vec![],
                    requires: vec![],
                },
                move |_| {
                    Ok(Box::new(HeldHostStep {
                        calls: 0,
                        gate: step_gate.clone(),
                        entered: entered.clone(),
                    }))
                },
            )
            .unwrap();
        document.game.as_mut().unwrap().execution.stages[0]
            .nodes
            .insert(
                0,
                SystemNode {
                    id: "ui-hold".into(),
                    module: "fixture.ui_hold".into(),
                    params: json!({}),
                    bindings: BTreeMap::new(),
                    after: vec![],
                },
            );
        // Both catalogs were explicitly extended above. Retain the installed
        // animation/runtime composition and its exact module versions.
        let previous_profile =
            module_engine_project::EngineProfile::from_document(&document).unwrap();
        let mut blueprint = previous_profile.blueprint.clone();
        blueprint.available_modules.insert("fixture.ui_hold".into());
        blueprint.default_execution = document.game.as_ref().unwrap().execution.clone();
        let mut fixture_profile =
            module_engine_project::EngineProfile::new("fixture.ui-hold", "1", blueprint).unwrap();
        if previous_profile.has_world_store_binding() {
            fixture_profile = fixture_profile.with_world_store_reader().unwrap();
        }
        let sdk = module_engine_script::read_sdk_identity(&root).unwrap();
        document.engine_profile = Some(fixture_profile.document_value().unwrap());
        composition
            .capture_lock(
                &document,
                fixture_profile.identity.clone(),
                Some(sdk.clone()),
            )
            .unwrap()
            .apply_to(&mut document);
        fixture_profile
            .validate_with_sdk(&document, &composition, Some(&sdk))
            .unwrap();
        composition.validate_lock(&document, Some(&sdk)).unwrap();
        let profile = module_engine_script::TestArtifactGuard::new(
            &root.join(".work/test-temp"),
            "ui-held-profile",
        )
        .unwrap();
        let host = GameHost::build(
            document.clone(),
            composition,
            module_engine_host::HostOptions {
                asset_root: root.clone(),
                backend_root: Some(root.clone()),
                compile_root: Some(root.clone()),
                render: module_engine_host::RenderMode::Graph,
                services: module_engine_player::service_registry_at(profile.path().to_path_buf())
                    .unwrap(),
                script_runtimes: module_engine_player::script_runtime_registry().unwrap(),
                services_enabled: false,
            },
            None,
        )
        .unwrap();
        workbench.game_document = Some(document.clone());
        workbench.compile_root = Some(root.clone());
        workbench.install_worker(host);
        let deadline = std::time::Instant::now() + Duration::from_secs(90);
        while workbench.game_snapshot().is_none() {
            workbench.poll_preparation(&document).unwrap();
            assert!(
                std::time::Instant::now() < deadline,
                "real async Game did not prepare: {}",
                diagnostic(&workbench, &source)
            );
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(
            workbench.host.is_none(),
            "interactive UI must not retain the live host"
        );
        let actor = workbench.game_snapshot().unwrap().actor_id;
        let identity = workbench.game_snapshot().unwrap().custom[0].identity;
        let frame = |workbench: &mut GameWorkbench,
                     document: &mut GraphDocument,
                     playing: bool,
                     phase: &str| {
            workbench
                .poll_preparation(document)
                .unwrap_or_else(|error| {
                    panic!(
                        "{phase}: preparation {error}; {}",
                        diagnostic(workbench, &document.custom_sources[id])
                    )
                });
            // This used to synchronously catch up 15 ticks (~1.2 seconds).
            workbench.tick(0.25, playing).unwrap_or_else(|error| {
                panic!(
                    "{phase}: tick {error}; {}",
                    diagnostic(workbench, &document.custom_sources[id])
                )
            });
            let mut playing = playing;
            workbench.begin_ui_frame();
            let output = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        Vec2::new(640., 480.),
                    )),
                    ..Default::default()
                },
                |ui| {
                    workbench.scene_ui(ui, document, &root, Some(&root), kind, &mut playing);
                },
            );
            assert!(!output.shapes.is_empty(), "{phase}: UI produced no drawing");
            output.drop_without_applying_deltas();
            workbench.finish_ui_frame();
        };
        frame(&mut workbench, &mut document, false, "warmup");
        workbench.tick(0., true).unwrap();
        let marker_deadline = std::time::Instant::now() + Duration::from_secs(15);
        while !marker.exists() {
            workbench.poll_preparation(&document).unwrap();
            assert!(
                std::time::Instant::now() < marker_deadline,
                "slow Custom never entered its real worker: {}",
                diagnostic(&workbench, &source)
            );
            std::thread::sleep(Duration::from_millis(1));
        }
        held.recv_timeout(Duration::from_secs(15)).unwrap();
        let started = std::time::Instant::now();
        for _ in 0..8 {
            frame(&mut workbench, &mut document, true, "slow-tick UI latency");
        }
        assert!(
            started.elapsed() < Duration::from_millis(600),
            "UI waited for slow tick/catch-up: {:?}",
            started.elapsed()
        );
        let edited = format!(
            "{}\n// compatible live edit\n",
            source.replace("json!(false)", "json!(true)")
        );
        document.custom_sources.insert(id.into(), edited.clone());
        workbench.request_custom(id, &edited, &root);
        assert!(workbench.pending.is_some());
        let compile_deadline = std::time::Instant::now() + Duration::from_secs(90);
        while workbench.pending.is_some() {
            frame(
                &mut workbench,
                &mut document,
                true,
                "compile while Host held",
            );
            assert!(
                std::time::Instant::now() < compile_deadline,
                "real compilation did not finish while Host held"
            );
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(
            workbench
                .worker_requests
                .values()
                .any(|request| matches!(request, WorkerRequest::Custom(_))),
            "compiled candidate must await publication by its Host"
        );
        assert!(
            workbench
                .game_snapshot()
                .unwrap()
                .custom
                .iter()
                .all(|instance| instance.source != edited)
        );
        assert!(workbench.custom_errors.is_empty());
        gate.release();
        let apply_deadline = std::time::Instant::now() + Duration::from_secs(90);
        while !workbench
            .game_snapshot()
            .unwrap()
            .custom
            .iter()
            .any(|instance| instance.source == edited && instance.state["live"] == true)
        {
            frame(&mut workbench, &mut document, true, "compile/apply");
            assert!(
                std::time::Instant::now() < apply_deadline,
                "compiled Game candidate did not reach its actor: {}",
                diagnostic(&workbench, &edited)
            );
            std::thread::sleep(Duration::from_millis(5));
        }
        let snapshot = workbench.game_snapshot().unwrap();
        assert_eq!(snapshot.actor_id, actor);
        assert_eq!(snapshot.custom[0].identity, identity);
        assert!(snapshot.state.tick > 0);
        assert!(snapshot.custom[0].state["ticks"].as_u64().unwrap() > 0);
        assert!(workbench.custom_errors.is_empty());
        assert!(workbench.pending.is_none());
        assert!(
            !workbench
                .worker_requests
                .values()
                .any(|request| matches!(request, WorkerRequest::Custom(_)))
        );
        let stopped = std::time::Instant::now();
        workbench.stop();
        assert!(
            stopped.elapsed() < Duration::from_millis(200),
            "Stop waited for worker destruction"
        );
        assert!(!workbench.has_game_host());
        assert!(workbench.game_snapshot().is_none());
        assert!(workbench.worker_commands.is_empty());
        assert!(workbench.worker_requests.is_empty());
        std::thread::sleep(Duration::from_millis(100));
        let _ = std::fs::remove_file(marker);
    }
    #[test]
    fn pending_worker_document_coalesces_to_one_latest_candidate() {
        let document = native_test_document();
        let mut workbench = GameWorkbench::default();
        workbench.next_worker_request(WorkerRequest::Document(Arc::new(document.clone())));
        let mut latest = document.clone();
        for index in 0..200 {
            latest.name = format!("latest {index}");
            workbench.queue_worker_document(&latest, false);
        }
        assert_eq!(workbench.worker_requests.len(), 1);
        assert!(workbench.worker_commands.is_empty());
        assert_eq!(
            workbench
                .worker_deferred_document
                .as_ref()
                .unwrap()
                .0
                .as_ref(),
            &latest
        );
        // Returning to the in-flight version cancels a previously queued edit.
        workbench.queue_worker_document(&document, false);
        assert!(workbench.worker_deferred_document.is_none());
    }
    #[test]
    fn interactive_undo_reverts_failed_gpu_target_and_paused_restart_bypasses_input_backlog() {
        module_engine_script::requires_offline_sdk!();
        crate::requires_editor_vulkan!();
        let root = crate::project::source_root();
        let document = native_test_document();
        let mut workbench = GameWorkbench::default();
        workbench
            .ensure(&document, &root, Some(&root), WorldKind::Ecs)
            .unwrap();
        workbench.set_background_game(true, None);
        let deadline = std::time::Instant::now() + Duration::from_secs(60);
        while workbench.game_snapshot().is_none() {
            workbench.poll_preparation(&document).unwrap();
            assert!(std::time::Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(2));
        }
        let actor = workbench.game_snapshot().unwrap().actor_id;
        let mut invalid = document.clone();
        let aa = invalid
            .root
            .nodes
            .iter_mut()
            .find(|node| node.module == "render.vulkan")
            .unwrap()
            .subgraph
            .as_mut()
            .unwrap()
            .nodes
            .iter_mut()
            .find(|node| node.module == "gpu.fxaa")
            .unwrap();
        aa.module = "gpu.custom".into();
        aa.params = json!({"source_id":"invalid-worker-aa", "manifest":module_engine_vulkan::builtin_manifest("gpu.fxaa").unwrap()});
        invalid.shader_sources.insert(
            "invalid-worker-aa".into(),
            "#error failed_ui_worker_target\n".into(),
        );
        workbench.sync_graphics(&invalid).unwrap();
        while workbench.worker_rejected_document.is_none() {
            workbench.poll_preparation(&invalid).unwrap();
            assert!(
                std::time::Instant::now() < deadline,
                "failed GPU target did not report"
            );
            std::thread::sleep(Duration::from_millis(2));
        }
        assert!(
            workbench
                .game_snapshot()
                .unwrap()
                .preparation_error
                .is_some()
        );
        // Undo returns exactly to game_document. That equality must not skip
        // delivery of the cancellation/revert to an autonomous owner.
        workbench
            .ensure(&document, &root, Some(&root), WorldKind::Ecs)
            .unwrap();
        assert!(
            workbench
                .worker_requests
                .values()
                .any(|request| matches!(request, WorkerRequest::Document(_)))
        );
        while workbench
            .game_snapshot()
            .unwrap()
            .preparation_error
            .is_some()
            || !workbench.worker_requests.is_empty()
        {
            workbench.poll_preparation(&document).unwrap();
            assert!(
                std::time::Instant::now() < deadline,
                "Undo did not restore accepted target"
            );
            std::thread::sleep(Duration::from_millis(2));
        }
        assert_eq!(workbench.game_snapshot().unwrap().actor_id, actor);
        assert!(
            workbench
                .game_snapshot()
                .unwrap()
                .accepted_document
                .execution_eq(&document)
        );
        workbench.worker_inputs = (0..128)
            .map(|_| {
                ArpgInput {
                    attack: true,
                    ..Default::default()
                }
                .into_input()
            })
            .collect();
        workbench.tick(0., false).unwrap();
        assert!(
            workbench.worker_inputs.is_empty(),
            "Pause must discard only unsent UI input before polling"
        );
        let epoch = workbench.game_snapshot().unwrap().epoch;
        workbench.worker_inputs = (0..128)
            .map(|_| {
                ArpgInput {
                    attack: true,
                    ..Default::default()
                }
                .into_input()
            })
            .collect();
        workbench.input.restart = true;
        workbench.tick(0., false).unwrap();
        assert!(
            workbench.worker_inputs.is_empty(),
            "R must cancel local pending attacks"
        );
        while workbench.game_snapshot().unwrap().epoch == epoch {
            workbench.tick(0., false).unwrap();
            assert!(
                std::time::Instant::now() < deadline,
                "paused R never reached real actor"
            );
            std::thread::sleep(Duration::from_millis(2));
        }
        assert!(workbench.take_restart_recovered());
        assert_eq!(workbench.game_snapshot().unwrap().state.tick, 0);
        workbench.stop();
    }
    #[test]
    fn rejected_full_host_retries_disk_header_repair_without_inline_edit() {
        module_engine_script::requires_offline_sdk!();
        crate::requires_editor_vulkan!();
        let (mut workbench, mut document, root, context) = preparation_fixture();
        let relative = format!(".work/full-host-retry-{}.hlsli", std::process::id());
        let header = root.join(&relative);
        std::fs::write(&header, "float external_gain() { return 0.2; }\n").unwrap();
        let graph = document
            .root
            .nodes
            .iter_mut()
            .find(|node| node.module == "render.vulkan")
            .unwrap()
            .subgraph
            .as_mut()
            .unwrap();
        let ao = graph.nodes.iter_mut().find(|node| node.id == "ao").unwrap();
        ao.module = "gpu.custom".into();
        ao.params = json!({"source_id":"full-host-retry", "manifest":module_engine_vulkan::custom_compute_manifest(), "gain":1.0});
        graph
            .edges
            .retain(|edge| edge.to_node != "ao" || edge.to_port == "color");
        document.shader_sources.insert(
            "full-host-retry".into(),
            format!(
                "#include \"{relative}\"\n{}",
                module_engine_vulkan::demo_custom_compute_source()
                    .replace("c.rgb*values[0].x", "c.rgb*values[0].x*external_gain()")
            ),
        );
        crate::project::stamp_composition_versions(
            &mut document,
            &crate::host::composition_at(&root).unwrap(),
        )
        .unwrap();
        let unchanged_document = document.clone();
        let (send, _) = fake_host_job(&mut workbench, &document, context);
        // The file is repaired while the worker is returning its older error.
        std::fs::write(&header, "float external_gain() { return 0.8; }\n").unwrap();
        assert!(
            send.send(Err("simulated earlier include failure".into()))
                .is_ok()
        );
        assert!(
            workbench
                .ensure(&document, &root, Some(&root), WorldKind::Objects)
                .is_err()
        );
        assert!(!workbench.has_pending_preparation());
        std::thread::sleep(std::time::Duration::from_millis(260));
        workbench
            .ensure(&document, &root, Some(&root), WorldKind::Objects)
            .unwrap();
        assert!(workbench.has_pending_preparation());
        let started = std::time::Instant::now();
        let deadline = started + Duration::from_secs(180);
        let mut next_report = started;
        while workbench.has_pending_preparation() {
            let now = std::time::Instant::now();
            if now >= next_report {
                eprintln!(
                    "host repair at {:?}: {:?}",
                    started.elapsed(),
                    workbench.activity_snapshots()
                );
                next_report = now + Duration::from_secs(10);
            }
            assert!(
                now < deadline,
                "repaired host did not complete: {:?}",
                workbench.activity_snapshots()
            );
            workbench.poll_preparation(&document).unwrap();
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        let host = workbench.host.as_mut().unwrap();
        host.set_services_enabled(false);
        let frame = host.render(96, 64).unwrap();
        assert_eq!(frame.rgba.len(), 96 * 64 * 4);
        assert!(
            frame
                .rgba
                .as_chunks::<4>()
                .0
                .windows(2)
                .any(|pixels| pixels[0] != pixels[1])
        );
        assert_eq!(document, unchanged_document);
        assert!(workbench.rejected_game.is_none());
        drop(workbench);
        std::fs::remove_file(header).unwrap();
    }
    #[test]
    fn recovered_game_frame_clears_only_its_owned_render_error() {
        let mut error = None;
        let mut render_error = None;
        update_render_diagnostic(
            &mut error,
            &mut render_error,
            Err("HLSL include failed".into()),
        );
        assert_eq!(error.as_deref(), Some("HLSL include failed"));
        assert_eq!(error, render_error);
        update_render_diagnostic(&mut error, &mut render_error, Ok(()));
        assert!(error.is_none() && render_error.is_none());
        for newer in [
            "Custom state migration failed",
            "New renderer preparation failed",
        ] {
            update_render_diagnostic(
                &mut error,
                &mut render_error,
                Err("Transient render failure".into()),
            );
            error = Some(newer.into());
            update_render_diagnostic(&mut error, &mut render_error, Ok(()));
            assert_eq!(error.as_deref(), Some(newer));
            assert!(render_error.is_none());
        }
        update_render_diagnostic(
            &mut error,
            &mut render_error,
            Err("First render error".into()),
        );
        update_render_diagnostic(
            &mut error,
            &mut render_error,
            Err("Second render error".into()),
        );
        assert_eq!(error.as_deref(), Some("Second render error"));
        update_render_diagnostic(&mut error, &mut render_error, Ok(()));
        assert!(error.is_none() && render_error.is_none());
    }
    #[test]
    fn game_frame_cache_paces_play_and_preserves_static_and_dirty_frames() {
        let mut cache = GameFrameCache::default();
        let mut key = GameFrameKey {
            revision: 1,
            camera: Camera::default(),
            size: [640, 360],
            tick: 0,
            time: 0.,
        };
        assert!(cache.should_render(key, 0, 0., false));
        key.revision = 2;
        assert!(
            !cache.should_render(key, 0, 0.1, false),
            "egui multipass must reuse the submitted frame"
        );
        assert!(
            cache.should_render(key, 1, 0.1, false),
            "accepted new host/renderer must invalidate static frame"
        );
        assert!(!cache.should_render(key, 2, 0.2, false));
        assert!(
            cache.should_render(key, 3, 0.351, false),
            "idle still periodically checks file-backed HLSL"
        );
        key.camera.yaw += 0.1;
        assert!(cache.should_render(key, 4, 0.36, false));
        key.size = [800, 450];
        assert!(cache.should_render(key, 5, 0.37, false));
        key.tick = 0;
        key.time = 0.;
        let mut cache = GameFrameCache::default();
        let mut renders = 0;
        for frame in 0..120 {
            key.revision += 1;
            key.tick += 1;
            key.time = frame as f64 / 120.;
            renders += usize::from(cache.should_render(key, frame, key.time, true));
            assert!(!cache.should_render(key, frame, key.time, true));
        }
        assert_eq!(
            renders, 60,
            "120 UI frames should submit 60 Game GPU frames"
        );
        let mut cache = GameFrameCache::default();
        let mut renders = 0;
        for frame in 0..60 {
            key.revision += 1;
            let now = frame as f64 / 60. + if frame % 2 == 0 { 0.0002 } else { -0.0002 };
            renders += usize::from(cache.should_render(key, frame, now, true));
        }
        assert_eq!(
            renders, 60,
            "small vsync jitter must retain 60 FPS instead of skipping every other frame"
        );
    }
    #[test]
    fn stable_preparation_context_and_preview_do_not_clone_or_resolve_per_frame() {
        let (mut workbench, mut document, root, context) = preparation_fixture();
        workbench.normalize_selection(document.game.as_ref().unwrap());
        for _ in 0..120 {
            assert!(matches!(
                workbench.preview_candidate(&document),
                DocumentCandidate::Borrowed(_)
            ));
            assert!(
                workbench
                    .preparation_context(&root, Some(&root), WorldKind::Objects)
                    .unwrap()
                    == context
            );
            workbench.poll_preparation(&document).unwrap();
        }
        assert_eq!(workbench.performance.context_resolutions, 1);
        assert_eq!(workbench.performance.normalized_document_clones, 0);
        workbench.scene = "boss".into();
        let first = workbench.preview_candidate(&document);
        assert_eq!(first.game.as_ref().unwrap().entry_scene, "boss");
        let first_game = first.game.clone();
        drop(first);
        for _ in 0..120 {
            let _ = workbench.preview_candidate(&document);
        }
        assert_eq!(workbench.performance.normalized_document_clones, 2);
        document
            .game
            .as_mut()
            .unwrap()
            .scenes
            .get_mut("boss")
            .unwrap()
            .objects[0]
            .object
            .transform
            .translation[0] += 1.;
        let changed = workbench.preview_candidate(&document);
        assert_ne!(first_game, changed.game);
        assert_eq!(workbench.performance.normalized_document_clones, 4);
        workbench
            .preparation_context(&root, None, WorldKind::Objects)
            .unwrap();
        workbench
            .preparation_context(&root, None, WorldKind::Ecs)
            .unwrap();
        assert_eq!(
            workbench.performance.context_resolutions, 3,
            "SDK/world context changes must invalidate the path cache"
        );
    }
    fn preparation_fixture() -> (GameWorkbench, GraphDocument, PathBuf, PreparationContext) {
        let root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../..")
            .canonicalize()
            .unwrap();
        let mut workbench = GameWorkbench::default();
        workbench.set_engine_context(Some(&root), &root);
        workbench.set_deferred_preparation(true);
        let context = workbench
            .preparation_context(&root, Some(&root), WorldKind::Objects)
            .unwrap();
        workbench.game_context = Some(context.clone());
        // This fixture exercises the legacy Object route explicitly. New game
        // templates now default to ECS; stale-candidate checks compare the
        // selected world with the prepared context.
        let mut document = native_test_document();
        document
            .root
            .nodes
            .iter_mut()
            .find(|node| node.module == "world.ecs")
            .unwrap()
            .module = "world.objects".into();
        (workbench, document, root, context)
    }
    fn fake_host_job(
        workbench: &mut GameWorkbench,
        document: &GraphDocument,
        context: PreparationContext,
    ) -> (mpsc::Sender<Result<GameHost, String>>, BuildProgress) {
        let (send, receiver) = mpsc::channel();
        let progress = BuildProgress::new("Test host candidate");
        workbench.game_activity = Some(progress.clone());
        let dependencies = game_host::ShaderDependencyWatch::new(document, &context.backend_root);
        workbench.game_preparation = Some(HostPreparation {
            document: document.clone(),
            context,
            receiver,
            progress: progress.clone(),
            dependencies,
            _job: None,
        });
        (send, progress)
    }
    fn staged_graph_job(
        workbench: &mut GameWorkbench,
        source: &GraphDocument,
        context: PreparationContext,
    ) -> (mpsc::Sender<Result<GameHost, String>>, BuildProgress) {
        let mut candidate = source.clone();
        let draft = &mut candidate.game.as_mut().unwrap().execution;
        draft.stages[0].name.push_str(" draft");
        workbench.stage_execution_draft_for_test(source, draft.clone());
        let (send, progress) = fake_host_job(workbench, &candidate, context);
        let job = workbench.game_preparation.take().unwrap();
        workbench.game_activity = None;
        workbench.hold_graph_job(source, 9, job);
        (send, progress)
    }

    #[test]
    fn rejected_graph_host_keeps_the_draft_and_the_accepted_executors() {
        let (mut workbench, document, _, context) = preparation_fixture();
        workbench.preview_document = Some(Arc::new(document.clone()));
        workbench.game_document = Some(document.clone());
        let (send, progress) = staged_graph_job(&mut workbench, &document, context);
        let draft = workbench.graph_draft.clone();
        let text = workbench.graph_text.clone();
        assert!(workbench.has_pending_preparation());
        assert!(workbench.poll_graph_apply(&document, 9).unwrap().is_none());
        assert!(send.send(Err("executor refused the graph".into())).is_ok());
        assert!(
            matches!(workbench.poll_graph_apply(&document, 9), Err(error) if error.contains("executor refused"))
        );
        assert_eq!(
            progress.snapshot().state,
            crate::activity::ActivityState::Failed
        );
        assert_eq!(workbench.preview_document.as_deref(), Some(&document));
        assert_eq!(workbench.game_document.as_ref(), Some(&document));
        assert_eq!(workbench.graph_draft, draft);
        assert_eq!(workbench.graph_text, text);
        assert!(workbench.has_graph_draft());
        assert!(!workbench.has_pending_preparation());
    }

    #[test]
    fn discarded_or_superseded_graph_has_no_late_effect() {
        let (mut workbench, source, _, context) = preparation_fixture();
        let (send, _) = staged_graph_job(&mut workbench, &source, context.clone());
        assert!(workbench.poll_graph_apply(&source, 10).is_err());
        assert!(workbench.has_graph_draft());
        let _ = send.send(Err("late error".into()));
        assert!(workbench.poll_graph_apply(&source, 10).unwrap().is_none());
        let (send, _) = staged_graph_job(&mut workbench, &source, context);
        workbench.discard_graph_draft();
        let _ = send.send(Err("discarded error".into()));
        assert!(workbench.poll_graph_apply(&source, 9).unwrap().is_none());
        assert!(!workbench.has_pending_preparation());
        assert!(!workbench.has_graph_draft());
        assert!(workbench.error.is_none());
    }

    #[test]
    fn preparation_poll_uses_the_same_active_kind_as_the_authored_request() {
        for kind in [WorldKind::Objects, WorldKind::Ecs] {
            let (mut workbench, mut document, root, _) = preparation_fixture();
            document
                .root
                .nodes
                .iter_mut()
                .find(|node| node.id == "world")
                .unwrap()
                .module = match kind {
                WorldKind::Objects => "world.objects",
                WorldKind::Ecs => "world.ecs",
                WorldKind::Custom => unreachable!(),
            }
            .into();
            document.root.nodes.push(make_node(
                "inactive-ecs",
                "world.ecs",
                "Inactive",
                [0., 0.],
                json!({}),
            ));
            let selected = game_host::world_kind(&document).unwrap();
            assert_eq!(selected, kind);
            let context = workbench
                .preparation_context(&root, Some(&root), selected)
                .unwrap();
            workbench.game_context = Some(context.clone());
            let (send, _) = fake_host_job(&mut workbench, &document, context);
            send.send(Err("current request diagnostic".into())).unwrap();
            // A matching request's failure is observable. Kind disagreement
            // used to discard it as obsolete and leave no host/error to poll.
            assert!(
                workbench
                    .poll_preparation(&document)
                    .unwrap_err()
                    .contains("current request diagnostic")
            );
            assert_eq!(workbench.rejected_game.as_ref().unwrap().1.kind, kind);
            assert!(!workbench.has_pending_preparation());
        }
    }
    #[test]
    fn deferred_host_failure_is_cached_across_layout_and_reports_terminal_activity() {
        let (mut workbench, mut document, root, context) = preparation_fixture();
        let (send, progress) = fake_host_job(&mut workbench, &document, context);
        assert!(send.send(Err("expected shader failure".into())).is_ok());
        assert!(
            workbench
                .ensure(&document, &root, Some(&root), WorldKind::Objects)
                .unwrap_err()
                .contains("expected shader failure")
        );
        assert_eq!(
            progress.snapshot().state,
            crate::activity::ActivityState::Failed
        );
        let elapsed = progress.snapshot().elapsed;
        document.root.nodes[0].position[0] += 100.;
        for _ in 0..4 {
            assert!(
                workbench
                    .ensure(&document, &root, Some(&root), WorldKind::Objects)
                    .is_err()
            );
            assert!(!workbench.has_pending_preparation());
        }
        assert_eq!(progress.snapshot().elapsed, elapsed);
        assert!(workbench.host.is_none());
    }
    #[test]
    fn deferred_host_ignores_stale_document_and_context_results() {
        let (mut workbench, mut document, _root, context) = preparation_fixture();
        let (send, progress) = fake_host_job(&mut workbench, &document, context.clone());
        document.game.as_mut().unwrap().entry_scene = "boss".into();
        assert!(send.send(Err("obsolete failure".into())).is_ok());
        workbench.poll_preparation(&document).unwrap();
        assert!(workbench.rejected_game.is_none());
        assert!(workbench.error.is_none());
        assert_eq!(
            progress.snapshot().state,
            crate::activity::ActivityState::Succeeded
        );
        let (send, progress) = fake_host_job(&mut workbench, &document, context.clone());
        let mut changed_context = context;
        changed_context.compile_root = None;
        workbench.game_context = Some(changed_context);
        assert!(send.send(Err("old SDK failure".into())).is_ok());
        workbench.poll_preparation(&document).unwrap();
        assert!(workbench.rejected_game.is_none());
        assert_eq!(
            progress.snapshot().state,
            crate::activity::ActivityState::Succeeded
        );
        assert!(workbench.host.is_none());
    }
    #[test]
    fn stop_invalidates_initial_host_request_before_a_late_result() {
        let (mut workbench, document, _root, context) = preparation_fixture();
        let (send, progress) = fake_host_job(&mut workbench, &document, context);
        workbench.tick(0., true).unwrap();
        assert!(
            !workbench.is_play_session(),
            "Play waits for the initial source copy"
        );
        assert!(workbench.has_pending_preparation());
        let (_custom_send, custom_receiver) = mpsc::channel();
        let custom_progress = BuildProgress::new("Pending Rust");
        workbench.custom_activity = Some(custom_progress.clone());
        workbench.pending = Some(("controller".into(), custom_receiver));
        workbench.stop();
        let _ = send.send(Err("late canceled request".into()));
        workbench.poll_preparation(&document).unwrap();
        assert!(!workbench.is_play_session());
        assert!(!workbench.has_pending_preparation());
        assert!(workbench.host.is_none());
        assert_eq!(
            progress.snapshot().state,
            crate::activity::ActivityState::Succeeded
        );
        assert_eq!(
            custom_progress.snapshot().state,
            crate::activity::ActivityState::Succeeded
        );
    }
    #[test]
    fn deferred_gpu_change_preserves_paused_play_and_bad_hlsl_keeps_last_good() {
        module_engine_script::requires_offline_sdk!();
        crate::requires_editor_vulkan!();
        let root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../..")
            .canonicalize()
            .unwrap();
        let mut workbench = GameWorkbench::default();
        workbench.set_engine_context(Some(&root), &root);
        let mut document = native_test_document();
        workbench
            .ensure(&document, &root, Some(&root), WorldKind::Ecs)
            .unwrap();
        let host = workbench.host.as_mut().unwrap();
        host.set_services_enabled(false);
        host.camera.yaw = 0.4;
        host.camera.target = [7., 0., 3.];
        host.session
            .apply_commands(&[WorldCommand::SetTransform {
                id: 1,
                transform: Transform {
                    translation: [4., 1., 2.],
                    ..Default::default()
                },
            }])
            .unwrap();
        let retained_state = host.session.state().clone();
        let retained_camera = host.camera;
        let slot = host.slots["game-controller"].clone();
        let host_address = host as *const GameHost;
        workbench.set_deferred_preparation(true);
        workbench.play_session = true; // A paused Play copy still owns its live state.
        let graph = document
            .root
            .nodes
            .iter_mut()
            .find(|node| node.module == "render.vulkan")
            .unwrap()
            .subgraph
            .as_mut()
            .unwrap();
        graph
            .nodes
            .iter_mut()
            .find(|node| node.module == "gpu.fxaa")
            .unwrap()
            .params["enabled"] = json!(false);
        workbench.sync_graphics(&document).unwrap();
        assert!(workbench.has_pending_preparation());
        assert_eq!(
            workbench.host.as_ref().unwrap() as *const GameHost,
            host_address
        );
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
        while workbench.has_pending_preparation() {
            assert!(
                std::time::Instant::now() < deadline,
                "GPU preparation timed out"
            );
            workbench.poll_preparation(&document).unwrap();
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        let host = workbench.host.as_mut().unwrap();
        assert_eq!(host as *const GameHost, host_address);
        assert_eq!(host.session.state(), &retained_state);
        assert_eq!(host.camera.target, retained_camera.target);
        assert_eq!(host.camera.yaw, retained_camera.yaw);
        assert!(std::sync::Arc::ptr_eq(
            &slot,
            &host.slots["game-controller"]
        ));
        assert!(host.accepted_document().execution_eq(&document));
        let before = host.render(160, 90).unwrap().rgba;
        let accepted = document.clone();
        let graph = document
            .root
            .nodes
            .iter_mut()
            .find(|node| node.module == "render.vulkan")
            .unwrap()
            .subgraph
            .as_mut()
            .unwrap();
        let aa = graph
            .nodes
            .iter_mut()
            .find(|node| node.module == "gpu.fxaa")
            .unwrap();
        aa.module = "gpu.custom".into();
        aa.params = json!({"source_id":"broken-aa", "manifest": module_engine_vulkan::builtin_manifest("gpu.fxaa").unwrap()});
        document.shader_sources.insert(
            "broken-aa".into(),
            "#error expected_async_hlsl_failure\n".into(),
        );
        crate::project::stamp_composition_versions(
            &mut document,
            &crate::host::composition_at(&root).unwrap(),
        )
        .unwrap();
        workbench.sync_graphics(&document).unwrap();
        let mut failed = false;
        while workbench.has_pending_preparation() {
            assert!(
                std::time::Instant::now() < deadline,
                "Invalid shader preparation timed out"
            );
            if workbench.poll_preparation(&document).is_err() {
                failed = true;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert!(failed);
        for _ in 0..3 {
            assert!(workbench.sync_graphics(&document).is_err());
            assert!(!workbench.has_pending_preparation());
        }
        let host = workbench.host.as_mut().unwrap();
        assert_eq!(host as *const GameHost, host_address);
        assert_eq!(host.session.state(), &retained_state);
        assert!(host.accepted_document().execution_eq(&accepted));
        assert_eq!(host.render(160, 90).unwrap().rgba, before);
        assert!(std::sync::Arc::ptr_eq(
            &slot,
            &host.slots["game-controller"]
        ));
        assert!(workbench.activity_snapshots().iter().any(|activity| {
            activity.state == crate::activity::ActivityState::Failed
                && activity
                    .error
                    .as_deref()
                    .is_some_and(|error| error.contains("expected_async_hlsl_failure"))
        }));
        workbench.poll_preparation(&accepted).unwrap();
        assert!(
            workbench.error.is_none(),
            "Reverting a rejected target clears its owned error"
        );
        workbench.last_preparation_error = Some("obsolete preparation error".into());
        workbench.error = Some("unrelated Custom failure".into());
        workbench.poll_preparation(&accepted).unwrap();
        assert_eq!(workbench.error.as_deref(), Some("unrelated Custom failure"));
        let context = workbench
            .preparation_context(&root, Some(&root), WorldKind::Ecs)
            .unwrap();
        workbench.game_context = Some(context.clone());
        let (_send, progress) = fake_host_job(&mut workbench, &accepted, context);
        workbench.tick(0.1, true).unwrap();
        assert_eq!(
            workbench.host.as_ref().unwrap().session.state(),
            &retained_state,
            "Already active Play also waits during a full executor rebuild"
        );
        assert!(progress.snapshot().detail.contains("Play is waiting"));
    }
    #[test]
    fn inactive_viewport_cannot_erase_input_and_consumption_releases_movement() {
        let mut workbench = GameWorkbench::default();
        merge_view_input(
            &mut workbench.input,
            ArpgInput {
                movement: [1., 0.],
                attack: true,
                aim_world: [4., 0., 2.],
                ..Default::default()
            }
            .into_input(),
            true,
        );
        merge_view_input(&mut workbench.input, GameInput::default(), false);
        assert!(workbench.input.attack());
        assert_eq!(workbench.input.aim_world(), [4., 0., 2.]);
        assert_eq!(workbench.input.movement(), [1., 0.]);
        workbench.tick(1. / 60., true).unwrap();
        assert_eq!(workbench.input, GameInput::default());
    }
    #[test]
    fn active_pane_held_updates_preserve_pressed_context_until_frame_consumption() {
        let mut workbench = GameWorkbench::default();
        merge_view_input(
            &mut workbench.input,
            ArpgInput {
                attack: true,
                aim_world: [4., 0., 2.],
                ..Default::default()
            }
            .into_input(),
            true,
        );
        merge_view_input(
            &mut workbench.input,
            ArpgInput {
                movement: [1., 0.],
                aim_world: [8., 0., 9.],
                ..Default::default()
            }
            .into_input(),
            true,
        );
        assert!(workbench.input.attack());
        assert_eq!(workbench.input.aim_world(), [4., 0., 2.]);
        assert_eq!(workbench.input.values["aim_world"], json!([8., 0., 9.]));
        assert_eq!(workbench.input.movement(), [1., 0.]);
        // Another module's edge adds its own captured data without erasing
        // the earlier action's context or copying held values into it.
        merge_view_input(
            &mut workbench.input,
            GameInput {
                actions: BTreeSet::from(["puzzle.use".into()]),
                action_values: BTreeMap::from([("puzzle.target".into(), json!(17))]),
                values: BTreeMap::from([("movement".into(), json!([-1., 0.]))]),
                ..Default::default()
            },
            true,
        );
        assert!(workbench.input.attack());
        assert!(workbench.input.pressed("puzzle.use"));
        assert_eq!(
            workbench.input.action_values["aim_world"],
            json!([4., 0., 2.])
        );
        assert_eq!(workbench.input.action_values["puzzle.target"], json!(17));
        assert_eq!(workbench.input.movement(), [-1., 0.]);
        workbench.tick(1. / 60., true).unwrap();
        assert_eq!(workbench.input, GameInput::default());
        workbench.tick(1. / 60., true).unwrap();
        assert!(workbench.input.actions.is_empty());
    }
    #[test]
    fn source_component_defaults_create_real_runtime_fields_in_an_empty_scene() {
        let composition = source_composition();
        let mut document = source_document();
        let defaults = composition
            .systems
            .components()
            .defaults("example.stats")
            .unwrap()
            .clone();
        let object = &mut document
            .game
            .as_mut()
            .unwrap()
            .scenes
            .get_mut("empty")
            .unwrap()
            .objects[0];
        let mut edited = defaults;
        set_component_field(&mut edited, "speed", json!(5.)).unwrap();
        set_component_field(&mut edited, "mode", json!("run")).unwrap();
        apply_component(object, None, "example.stats", edited);
        assert!(
            composition
                .activity(&document)
                .unwrap()
                .components
                .contains("example.stats")
        );
        assert!(
            !composition
                .validate_document(&document)
                .iter()
                .any(|diagnostic| diagnostic.severity == Severity::Error)
        );
        let saved = serde_json::to_vec(&document).unwrap();
        let restored: GraphDocument = serde_json::from_slice(&saved).unwrap();
        let session = GameSession::new_with_registry(
            restored.game.unwrap(),
            WorldKind::Ecs,
            composition.systems.clone(),
        )
        .unwrap();
        assert_eq!(
            session.state().world.component(1, "example.stats").unwrap()["speed"],
            json!(5.)
        );
        assert_eq!(
            session.state().world.component(1, "example.stats").unwrap()["mode"],
            json!("run")
        );
        assert_eq!(
            session.state().world.component(1, "example.stats").unwrap()["offset"],
            json!([1., 2., 3.])
        );
        document.game.as_mut().unwrap().execution.stages[0]
            .nodes
            .clear();
        assert!(
            !composition
                .activity(&document)
                .unwrap()
                .components
                .contains("example.stats")
        );
        assert_eq!(
            document.game.as_ref().unwrap().scenes["empty"].objects[0].components["example.stats"]
                ["speed"],
            json!(5.)
        );
    }
    use super::*;

    #[test]
    fn new_update_binding_uses_only_one_existing_authored_source() {
        let modules = crate::host::registry().unwrap();
        let mut game = module_engine_core::GameProject::empty();
        let mut sources = std::collections::BTreeMap::from([
            ("project-tick".into(), "first".into()),
            ("other-tick".into(), "second".into()),
        ]);
        assert_eq!(sole_update_source(&game, &modules, &sources), None);
        let node = |id: &str, source: &str| SystemNode {
            id: id.into(),
            module: "custom.rust.update".into(),
            params: json!({"source_id":source}),
            bindings: Default::default(),
            after: vec![],
        };
        game.execution.stages = vec![SystemStage {
            name: "Update".into(),
            nodes: vec![
                node("first", "project-tick"),
                node("second", "project-tick"),
            ],
        }];
        let chosen = sole_update_source(&game, &modules, &sources);
        assert_eq!(chosen.as_deref(), Some("project-tick"));
        assert_eq!(
            default_system_params(&modules, "custom.rust.update", chosen.as_deref()),
            json!({"source_id":"project-tick"})
        );
        assert_eq!(
            default_system_params(&modules, "world.ecs", chosen.as_deref()),
            json!({})
        );
        game.execution.stages[0]
            .nodes
            .push(node("third", "other-tick"));
        assert_eq!(sole_update_source(&game, &modules, &sources), None);
        game.execution.stages[0].nodes.pop();
        assert!(validate_update_sources(&game.execution, &modules, &sources).is_ok());
        let params = &mut game.execution.stages[0].nodes[0].params;
        *params = json!({});
        assert_eq!(
            validate_update_sources(&game.execution, &modules, &sources).unwrap_err(),
            "Update system 'first': choose a source_id"
        );
        game.execution.stages[0].nodes[0].params = json!({"source_id":"project-tick"});
        sources.remove("project-tick");
        assert!(validate_update_sources(&game.execution, &modules, &sources).is_err());
        assert_eq!(sole_update_source(&game, &modules, &sources), None);
        assert_eq!(
            default_system_params(&modules, "custom.rust.update", None),
            json!({})
        );
    }

    fn source_schema() -> ComponentSchema {
        let id = "example.stats";
        let defaults = json!({"speed":2.,"mode":"walk","enabled":true,"title":"Scout","offset":[1.,2.,3.],"target":null,"icon":null});
        let fields = vec![
            (
                "speed",
                "Travel speed",
                PropertyType::Number { min: 0., max: 10. },
            ),
            (
                "mode",
                "Movement mode",
                PropertyType::Enum {
                    choices: vec!["walk".into(), "run".into()],
                },
            ),
            ("enabled", "Enabled", PropertyType::Boolean),
            ("title", "Title", PropertyType::Text { max_len: 32 }),
            (
                "offset.0",
                "Offset X",
                PropertyType::Number {
                    min: -10.,
                    max: 10.,
                },
            ),
            (
                "offset.1",
                "Offset Y",
                PropertyType::Number {
                    min: -10.,
                    max: 10.,
                },
            ),
            (
                "offset.2",
                "Offset Z",
                PropertyType::Number {
                    min: -10.,
                    max: 10.,
                },
            ),
            (
                "target",
                "Target",
                PropertyType::ObjectReference {
                    required_components: vec![id.into()],
                    optional: true,
                },
            ),
            (
                "icon",
                "Portrait",
                PropertyType::AssetReference {
                    kinds: vec!["png".into()],
                    optional: true,
                },
            ),
        ]
        .into_iter()
        .map(|(path, label, value_type)| PropertySchema {
            id: format!("{id}.{path}"),
            label: label.into(),
            scope: PropertyScope::Component {
                component: id.into(),
            },
            default: component_field(&defaults, path).unwrap().clone(),
            value_type,
            requires_modules: vec![],
            requires_components: vec![],
        })
        .collect();
        ComponentSchema {
            id: id.into(),
            owner_module: "example.stats.system".into(),
            version: "1".into(),
            label: "Character settings".into(),
            defaults,
            fields,
            requires_modules: vec![],
            requires_components: vec![],
        }
    }

    fn source_composition() -> CompositionContext {
        struct SourceSystem;
        impl ExecutableSystem for SourceSystem {
            fn step(&mut self, _: &mut SystemContext<'_>, _: &mut Value) -> Result<(), String> {
                Ok(())
            }
        }
        let mut composition = crate::host::composition_at(Path::new(".")).unwrap();
        composition
            .systems
            .components_mut()
            .register(source_schema())
            .unwrap();
        composition
            .systems
            .register(
                SystemDescriptor {
                    id: "example.stats.system".into(),
                    state_schema: "example.stats/1".into(),
                    components: vec!["example.stats".into()],
                    ports: vec![],
                    requires: vec![],
                },
                |_| Ok(Box::new(SourceSystem)),
            )
            .unwrap();
        CompositionContext::new(composition.modules, composition.systems).unwrap()
    }

    fn source_document() -> GraphDocument {
        let mut document = demo_document(WorldKind::Objects);
        document.game = Some(GameProject {
            player_preferences: None,
            scene_assets: Default::default(),
            entry_scene: "empty".into(),
            scenes: BTreeMap::from([(
                "empty".into(),
                AuthoredScene {
                    name: "Empty".into(),
                    objects: vec![AuthoredObject::new(WorldObject {
                        id: 1,
                        parent: None,
                        transform: Transform::default(),
                        color: [255; 4],
                    })],
                },
            )]),
            prefabs: BTreeMap::new(),
            audio_cues: BTreeMap::new(),
            execution: ExecutionGraph {
                resources: vec![],
                stages: vec![SystemStage {
                    name: "Source".into(),
                    nodes: vec![SystemNode {
                        id: "source".into(),
                        module: "example.stats.system".into(),
                        params: json!({}),
                        bindings: BTreeMap::new(),
                        after: vec![],
                    }],
                }],
            },
        });
        document
    }

    #[cfg(feature = "history-probe")]
    #[test]
    fn inspector_warm_draw_with_unrelated_scene() {
        let root = crate::project::source_root();
        for other_objects in [0_u64, 2048, 8192] {
            let mut document = crate::source_modules::tests::document();
            let game = document.game.as_mut().unwrap();
            let seed = &game.scenes["empty"].objects[0];
            let objects = (0..other_objects)
                .map(|i| {
                    let mut next = seed.clone();
                    next.object.id = 2 + i;
                    next.components
                        .insert("example.spin".into(), json!({"speed": 1.0}));
                    next
                })
                .collect();
            game.scenes.insert(
                "unrelated".into(),
                AuthoredScene {
                    name: "Unrelated".into(),
                    objects,
                },
            );
            crate::host::validate_document_at(&document, &root).unwrap();
            let original = document.clone();
            let mut workbench = GameWorkbench::default();
            workbench.set_engine_context(None, &root);
            workbench.scene = "empty".into();
            workbench.select(Some(1));
            let context = egui::Context::default();
            let mut draw = || {
                let mut output = context.run_ui(egui::RawInput::default(), |ui| {
                    assert!(workbench.edit_inspector(ui, &document, Some(1)).is_none());
                });
                output.textures_delta.clear();
                assert!(!output.shapes.is_empty());
                assert!(workbench.error.is_none(), "{:?}", workbench.error);
                let cache = workbench.inspector_cache.as_ref().unwrap();
                assert_eq!(cache.selected, Some(1));
                assert_eq!(cache.scene, "empty");
                Arc::clone(&cache.prepared)
            };
            let warm = draw();
            let mut times = Vec::with_capacity(40);
            for _ in 0..40 {
                let started = std::time::Instant::now();
                let current = draw();
                times.push(started.elapsed().as_secs_f64() * 1000.);
                assert!(Arc::ptr_eq(&warm, &current));
            }
            assert_eq!(document, original);
            assert!(!workbench.has_inspector_drafts());
            times.sort_by(f64::total_cmp);
            println!(
                "INSPECTOR_WARM_DRAW {}",
                json!({"other_objects":other_objects,"sorted_ms":times,"median_ms":(times[19]+times[20])/2.,"p95_ms":times[37],"scope":"cached selection, one egui update, no native presentation"})
            );
        }
    }

    #[test]
    fn inspector_cache_reuses_source_and_reconciles_changed_authoring() {
        let root = crate::project::source_root();
        let mut document = crate::source_modules::tests::document();
        let mut workbench = GameWorkbench::default();
        workbench.set_engine_context(None, &root);
        workbench.scene = "empty".into();
        let id = document.game.as_ref().unwrap().scenes["empty"].objects[0]
            .object
            .id;
        workbench.select(Some(id));
        let ctx = egui::Context::default();
        let draw = |workbench: &mut GameWorkbench, document: &GraphDocument, revision| {
            ctx.run_ui(egui::RawInput::default(), |ui| {
                assert!(
                    workbench
                        .edit_inspector(ui, document, Some(revision))
                        .is_none()
                );
            })
            .textures_delta
            .clear();
            Arc::clone(&workbench.inspector_cache.as_ref().unwrap().prepared)
        };
        let before = draw(&mut workbench, &document, 0);
        assert!(Arc::ptr_eq(&before, &draw(&mut workbench, &document, 0)));
        workbench.advanced.push(' ');
        let draft = workbench.advanced.clone();
        let mut changed = document.clone();
        changed
            .game
            .as_mut()
            .unwrap()
            .scenes
            .get_mut("empty")
            .unwrap()
            .objects[0]
            .components
            .insert("opaque".into(), json!({ "extra": null }));
        let after = draw(&mut workbench, &changed, 1);
        assert!(!Arc::ptr_eq(&before, &after));
        assert_eq!(workbench.advanced, draft);
        assert!(workbench.inspector_drafts.raw_conflict());
        workbench.discard_inspector_drafts();
        assert!(Arc::ptr_eq(&after, &draw(&mut workbench, &changed, 1)));
        assert!(workbench.advanced.contains("opaque"));

        // The same scene and object IDs can survive Undo or a project change.
        std::mem::swap(&mut document, &mut changed);
        draw(&mut workbench, &changed, 2);
        assert!(!workbench.advanced.contains("opaque"));
        draw(&mut workbench, &document, 3);
        assert!(workbench.advanced.contains("opaque"));
        workbench.select(None);
        let no_selection = draw(&mut workbench, &document, 3);
        assert!(no_selection.1.raw.is_none());
    }

    #[test]
    fn inspector_applies_only_the_linked_template_and_retains_a_rejected_draft() {
        let root = crate::project::source_root();
        let mut document = crate::source_modules::tests::document();
        let game = document.game.as_mut().unwrap();
        let base = Prefab {
            color: [180, 150, 90, 255],
            components: BTreeMap::new(),
        };
        let mut changed = base.clone();
        changed.color = [80, 90, 100, 255];
        game.prefabs.insert("linked".into(), base.clone());
        game.prefabs.insert("untouched".into(), base.clone());
        let scene = game.scenes.get_mut("empty").unwrap();
        scene.objects[0].prefab = Some("linked".into());
        let mut unrelated = scene.clone();
        unrelated.objects[0].object.id = 7;
        unrelated.objects[0]
            .components
            .insert("other".into(), json!({"tag":null}));
        game.scenes.insert("other".into(), unrelated);
        let original = game.clone();
        let mut workbench = GameWorkbench::default();
        workbench.set_engine_context(None, &root);
        workbench.scene = "empty".into();
        workbench.select(Some(1));
        workbench.template_drafts.insert(
            "linked".into(),
            TemplateDraft {
                base,
                value: changed.clone(),
            },
        );
        let ctx = egui::Context::default();
        ctx.all_styles_mut(|style| style.animation_time = 0.);
        let frame = |workbench: &mut GameWorkbench, events| {
            let mut proposal = None;
            let mut output = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        Vec2::new(1200., 1600.),
                    )),
                    events,
                    ..Default::default()
                },
                |ui| {
                    if let Some((candidate, _)) = workbench.edit_inspector(ui, &document, Some(5)) {
                        proposal = Some(candidate);
                    }
                },
            );
            output.textures_delta.clear();
            (output, proposal)
        };
        let click = |workbench: &mut GameWorkbench, label: &str| {
            let (before, untouched) = frame(workbench, vec![]);
            assert!(untouched.is_none());
            let point = before
                .shapes
                .iter()
                .find_map(|shape| match &shape.shape {
                    egui::Shape::Text(text) if text.galley.text() == label => {
                        Some(text.pos + text.galley.size() * 0.5)
                    }
                    _ => None,
                })
                .unwrap_or_else(|| panic!("missing {label}"));
            let mut proposal = None;
            for pressed in [true, false] {
                let (_, candidate) = frame(
                    workbench,
                    vec![
                        egui::Event::PointerMoved(point),
                        egui::Event::PointerButton {
                            pos: point,
                            button: egui::PointerButton::Primary,
                            pressed,
                            modifiers: Default::default(),
                        },
                    ],
                );
                if candidate.is_some() {
                    assert!(proposal.is_none());
                    proposal = candidate;
                }
            }
            proposal
        };
        assert!(click(&mut workbench, "Linked template source: linked").is_none());
        let candidate = click(&mut workbench, "Apply template defaults to instances").unwrap();
        let mut expected = original.clone();
        expected.prefabs.insert("linked".into(), changed.clone());
        assert_eq!(candidate, expected);
        assert_eq!(document.game.as_ref().unwrap(), &original);
        workbench.reconcile_template_drafts(document.game.as_ref());
        assert_eq!(workbench.template_drafts["linked"].value, changed);
        workbench.reconcile_template_drafts(Some(&candidate));
        assert!(workbench.template_drafts.is_empty());
    }

    #[test]
    fn inspector_renders_registered_source_fields_and_apply_changes_the_running_component() {
        let root = crate::project::source_root();
        let composition = crate::host::composition_at(&root).unwrap();
        let mut document = crate::source_modules::tests::document();
        let defaults = composition
            .systems
            .components()
            .defaults("example.spin")
            .unwrap()
            .clone();
        document
            .game
            .as_mut()
            .unwrap()
            .scenes
            .get_mut("empty")
            .unwrap()
            .objects[0]
            .components
            .insert("example.spin".into(), defaults);
        let mut workbench = GameWorkbench::default();
        workbench.scene.clone_from(&"empty".into());
        workbench.select(Some(1));
        workbench.set_engine_context(None, &root);
        let ctx = egui::Context::default();
        ctx.all_styles_mut(|style| style.animation_time = 0.);
        let frame = |workbench: &mut GameWorkbench, document: &mut GraphDocument, events| {
            ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        Vec2::new(1200., 1200.),
                    )),
                    events,
                    ..Default::default()
                },
                |ui| {
                    workbench.inspector_ui(ui, document);
                },
            )
        };
        let output = frame(&mut workbench, &mut document, vec![]);
        assert!(workbench.error.is_none(), "{:?}", workbench.error);
        for label in ["Rotation", "Radians per second", "Axis", "Enabled"] {
            assert!(output.shapes.iter().any(|shape| matches!(&shape.shape, egui::Shape::Text(text) if text.galley.text() == label)), "missing schema label {label}");
        }
        let point = output
            .shapes
            .iter()
            .find_map(|shape| match &shape.shape {
                egui::Shape::Text(text) if text.galley.text() == "Apply fields" => {
                    Some(text.pos + text.galley.size() * 0.5)
                }
                _ => None,
            })
            .expect("source component has the ordinary Apply fields action");
        output.drop_without_applying_deltas();
        set_component_field(
            workbench.component_drafts.get_mut("example.spin").unwrap(),
            "speed",
            json!(3.),
        )
        .unwrap();
        for pressed in [true, false] {
            frame(
                &mut workbench,
                &mut document,
                vec![
                    egui::Event::PointerMoved(point),
                    egui::Event::PointerButton {
                        pos: point,
                        button: egui::PointerButton::Primary,
                        pressed,
                        modifiers: Default::default(),
                    },
                ],
            )
            .drop_without_applying_deltas();
        }
        assert_eq!(
            document.game.as_ref().unwrap().scenes["empty"].objects[0].components["example.spin"]["speed"],
            json!(3.)
        );
        assert!(
            workbench.host.is_none() && workbench.preview_host.is_none(),
            "schema inspection must not initialize rendering"
        );
        let reopened: GraphDocument =
            serde_json::from_slice(&serde_json::to_vec(&document).unwrap()).unwrap();
        let mut session = GameSession::new_with_registry(
            reopened.game.unwrap(),
            WorldKind::Ecs,
            composition.systems,
        )
        .unwrap();
        session.step(1. / 60., &GameInput::default()).unwrap();
        assert!(
            (session.state().world.object(1).unwrap().transform.rotation[1] - 0.05).abs() < 0.00001
        );
    }

    #[test]
    fn inspector_component_apply_retains_second_draft_across_object_selection() {
        struct OtherSystem;
        impl ExecutableSystem for OtherSystem {
            fn step(&mut self, _: &mut SystemContext<'_>, _: &mut Value) -> Result<(), String> {
                Ok(())
            }
        }
        let mut composition = source_composition();
        let mut other = source_schema();
        other.id = "example.other".into();
        for field in &mut other.fields {
            field.id = field.id.replace("example.stats.", "example.other.");
            field.scope = PropertyScope::Component {
                component: "example.other".into(),
            };
        }
        other.label = "Other stats".into();
        composition
            .systems
            .components_mut()
            .register(other)
            .unwrap();
        composition
            .systems
            .register(
                SystemDescriptor {
                    id: "example.other.system".into(),
                    state_schema: "other/1".into(),
                    components: vec!["example.other".into()],
                    ports: vec![],
                    requires: vec![],
                },
                |_| Ok(Box::new(OtherSystem)),
            )
            .unwrap();
        let mut document = source_document();
        let game = document.game.as_mut().unwrap();
        let composition =
            CompositionContext::new(composition.modules, composition.systems).unwrap();
        game.execution.stages[0].nodes.push(SystemNode {
            id: "other".into(),
            module: "example.other.system".into(),
            params: json!({}),
            bindings: BTreeMap::new(),
            after: vec![],
        });
        let object = &mut game.scenes.get_mut("empty").unwrap().objects[0];
        for name in ["example.stats", "example.other"] {
            object
                .components
                .insert(name.into(), source_schema().defaults);
        }
        let mut second = object.clone();
        second.object.id = 2;
        game.scenes.get_mut("empty").unwrap().objects.push(second);
        let mut workbench = GameWorkbench::default();
        workbench.scene = "empty".into();
        workbench.select(Some(1));
        let ctx = egui::Context::default();
        ctx.all_styles_mut(|style| style.animation_time = 0.);
        let frame = |workbench: &mut GameWorkbench, document: &mut GraphDocument, events| {
            ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        Vec2::new(1200., 1800.),
                    )),
                    events,
                    ..Default::default()
                },
                |ui| {
                    workbench.inspector_ui_with_composition(ui, document, &composition);
                },
            )
        };
        frame(&mut workbench, &mut document, vec![]).drop_without_applying_deltas();
        assert!(workbench.error.is_none(), "{:?}", workbench.error);
        workbench.component_drafts.get_mut("example.other").unwrap()["speed"] = json!(7.);
        workbench.component_drafts.get_mut("example.stats").unwrap()["speed"] = json!(9.);
        let output = frame(&mut workbench, &mut document, vec![]);
        let point = output
            .shapes
            .iter()
            .find_map(|s| match &s.shape {
                egui::Shape::Text(t) if t.galley.text() == "Apply fields" => {
                    Some(t.pos + t.galley.size() * 0.5)
                }
                _ => None,
            })
            .unwrap();
        output.drop_without_applying_deltas();
        for pressed in [true, false] {
            frame(
                &mut workbench,
                &mut document,
                vec![
                    egui::Event::PointerMoved(point),
                    egui::Event::PointerButton {
                        pos: point,
                        button: egui::PointerButton::Primary,
                        pressed,
                        modifiers: Default::default(),
                    },
                ],
            )
            .drop_without_applying_deltas();
        }
        assert_eq!(
            document.game.as_ref().unwrap().scenes["empty"].objects[0].components["example.other"]
                ["speed"],
            7.
        );
        workbench.select(Some(2));
        frame(&mut workbench, &mut document, vec![]).drop_without_applying_deltas();
        assert_eq!(workbench.component_drafts["example.stats"]["speed"], 2.);
        workbench.select(Some(1));
        frame(&mut workbench, &mut document, vec![]).drop_without_applying_deltas();
        assert_eq!(workbench.component_drafts["example.stats"]["speed"], 9.);
        assert!(workbench.has_inspector_drafts());
        workbench.discard_inspector_drafts();
        frame(&mut workbench, &mut document, vec![]).drop_without_applying_deltas();
        assert_eq!(workbench.component_drafts["example.stats"]["speed"], 2.);
    }

    #[test]
    fn inspector_transform_axes_stay_inside_narrow_form_instead_of_clipping_z() {
        let composition = source_composition();
        for width in [240., 480., 720.] {
            let mut document = source_document();
            let mut workbench = GameWorkbench::default();
            workbench.scene = "empty".into();
            workbench.select(Some(1));
            let ctx = egui::Context::default();
            crate::app::configure_style(&ctx);
            let output = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        Vec2::new(width, 1800.),
                    )),
                    ..Default::default()
                },
                |ui| {
                    workbench.inspector_ui_with_composition(ui, &mut document, &composition);
                },
            );
            let axes: Vec<_> = output
                .shapes
                .iter()
                .filter_map(|shape| match &shape.shape {
                    egui::Shape::Text(t)
                        if ["X ", "Y ", "Z "]
                            .iter()
                            .any(|prefix| t.galley.text().starts_with(prefix)) =>
                    {
                        Some((
                            t.galley.text().to_owned(),
                            egui::Rect::from_min_size(t.pos, t.galley.size()),
                            shape.clip_rect,
                        ))
                    }
                    _ => None,
                })
                .collect();
            output.drop_without_applying_deltas();
            assert_eq!(
                axes.len(),
                9,
                "Every Transform axis must be rendered at width {width}: {axes:?}"
            );
            for (text, bounds, clip) in axes {
                assert!(
                    clip.expand(1.).contains_rect(bounds),
                    "{text} clipped at {width}: {bounds:?}, {clip:?}"
                );
            }
        }
    }

    #[test]
    fn ambiguous_draft_raw_component_is_never_partially_applied() {
        let mut object = AuthoredObject::new(WorldObject {
            id: 1,
            parent: None,
            transform: Transform::default(),
            color: [255; 4],
        });
        let before = object.clone();
        let text =
            r#"{"components":{"foreign":{"a":[{"k":1,"k":2}]}},"overrides":{},"references":{}}"#;
        assert!(
            apply_raw_object(&mut object, text)
                .unwrap_err()
                .contains("Duplicate JSON key 'k'")
        );
        assert_eq!(object, before);
        apply_raw_object(&mut object, r#"{"components":{"foreign":{"a":[{"k":1},{"k":null}]}},"overrides":{},"references":{}}"#).unwrap();
        assert_eq!(
            object.components["foreign"],
            serde_json::json!({"a":[{"k":1},{"k":null}]})
        );
    }

    #[test]
    fn inspector_origin_uses_exact_owner_and_distinguishes_inheritance_from_local_data() {
        let mut object = AuthoredObject::new(WorldObject {
            id: 1,
            parent: None,
            transform: Transform::default(),
            color: [255; 4],
        });
        let prefab = Prefab {
            color: [255; 4],
            components: BTreeMap::from([
                ("foo".into(), json!({"value":1})),
                ("foo.bar".into(), json!({"value":2})),
            ]),
        };
        object.prefab = Some("shared".into());
        assert_eq!(
            component_origin(&object, Some(&prefab), "foo"),
            "Inherited from linked template"
        );
        object.overrides.insert("foo.bar.value".into(), json!(3));
        assert_eq!(
            component_origin(&object, Some(&prefab), "foo"),
            "Inherited from linked template"
        );
        assert_eq!(
            component_origin(&object, Some(&prefab), "foo.bar"),
            "Linked template · local overrides"
        );
        object
            .components
            .insert("foo".into(), json!({"literal.key":null}));
        assert_eq!(
            component_origin(&object, Some(&prefab), "foo"),
            "Linked template · local component data"
        );
        object.overrides.insert("foo.value".into(), json!(4));
        assert_eq!(
            component_origin(&object, Some(&prefab), "foo"),
            "Linked template · local data and overrides"
        );
        assert_eq!(component_origin(&object, None, "foo"), "Local component");
    }

    #[test]
    fn inspector_apply_preserves_partial_prefab_aggregates_and_effective_defaults_after_save() {
        struct Noop;
        impl ExecutableSystem for Noop {
            fn step(&mut self, _: &mut SystemContext<'_>, _: &mut Value) -> Result<(), String> {
                Ok(())
            }
        }
        let component = "audit.stats";
        let owner = "audit.stats.owner";
        let mut systems = SystemRegistry::builtin();
        systems
            .components_mut()
            .register(ComponentSchema {
                id: component.into(),
                owner_module: owner.into(),
                version: "1".into(),
                label: "Partial prefab stats".into(),
                defaults: json!({"stats":{"speed":1.,"weight":3.},"slots":[{"speed":1.,"weight":3.},{"speed":1.,"weight":3.}],"target":1}),
                fields: [
                    ("stats.speed", 1.),
                    ("stats.weight", 3.),
                    ("slots.0.speed", 1.),
                    ("slots.0.weight", 3.),
                    ("slots.1.speed", 1.),
                    ("slots.1.weight", 3.),
                ]
                    .into_iter()
                    .map(|(path, default)| PropertySchema {
                        id: format!("{component}.{path}"),
                        label: path.into(),
                        scope: PropertyScope::Component {
                            component: component.into(),
                        },
                        value_type: PropertyType::Number { min: 0., max: 20. },
                        default: json!(default),
                        requires_modules: vec![],
                        requires_components: vec![],
                    })
                    .chain(std::iter::once(PropertySchema {
                        id: format!("{component}.target"),
                        label: "Nullable target".into(),
                        scope: PropertyScope::Component {
                            component: component.into(),
                        },
                        value_type: PropertyType::ObjectReference {
                            required_components: vec![],
                            optional: true,
                        },
                        default: json!(1),
                        requires_modules: vec![],
                        requires_components: vec![],
                    }))
                    .collect(),
                requires_modules: vec![],
                requires_components: vec![],
            })
            .unwrap();
        systems
            .register(
                SystemDescriptor {
                    id: owner.into(),
                    state_schema: "audit.stats/1".into(),
                    components: vec![component.into()],
                    ports: vec![],
                    requires: vec![],
                },
                |_| Ok(Box::new(Noop)),
            )
            .unwrap();
        let composition = CompositionContext::new(ModuleRegistry::builtin(), systems).unwrap();
        let artifacts = module_engine_script::TestArtifactGuard::new(
            &crate::project::source_root().join(".work/test-temp"),
            "inspector-partial-prefab",
        )
        .unwrap();
        for change in [
            "unchanged",
            "default-leaf",
            "local-aggregate",
            "array-local-aggregate",
            "valid-null",
        ] {
            let mut document = source_document();
            let game = document.game.as_mut().unwrap();
            game.execution.stages[0].nodes = vec![SystemNode {
                id: "stats".into(),
                module: owner.into(),
                params: json!({}),
                bindings: BTreeMap::new(),
                after: vec![],
            }];
            game.prefabs.insert(
                "partial".into(),
                Prefab {
                    color: [255; 4],
                    components: BTreeMap::from([(
                        component.into(),
                        json!({"stats":{"speed":2.},"slots":[{"speed":2.},{"speed":5.}],"target":1,"archive":{"preserved":[9,8,7]}}),
                    )]),
                },
            );
            game.scenes.get_mut("empty").unwrap().objects[0].prefab = Some("partial".into());
            let profile = crate::engine_profiles::from_blueprint(
                &document,
                &composition,
                crate::engine_profiles::ProfileKind::Neutral,
            )
            .unwrap();
            crate::engine_profiles::attach(&mut document, &composition, &profile).unwrap();
            let validate = |document: &GraphDocument| {
                profile
                    .validate_with_sdk(document, &composition, Some(&SdkIdentity::current()))
                    .unwrap();
                let errors: Vec<_> = composition
                    .validate_document(document)
                    .into_iter()
                    .filter(|diagnostic| diagnostic.severity == Severity::Error)
                    .collect();
                assert!(errors.is_empty(), "{errors:?}");
                composition.validate_game(document).unwrap();
            };
            validate(&document);
            let authored_before = document.clone();
            let mut workbench = GameWorkbench::default();
            workbench.scene = "empty".into();
            workbench.select(Some(1));
            let ctx = egui::Context::default();
            ctx.all_styles_mut(|style| style.animation_time = 0.);
            let frame = |workbench: &mut GameWorkbench, document: &mut GraphDocument, events| {
                ctx.run_ui(
                    egui::RawInput {
                        screen_rect: Some(egui::Rect::from_min_size(
                            egui::Pos2::ZERO,
                            Vec2::new(1200., 1600.),
                        )),
                        events,
                        ..Default::default()
                    },
                    |ui| {
                        workbench.inspector_ui_with_composition(ui, document, &composition);
                    },
                )
            };
            let output = frame(&mut workbench, &mut document, vec![]);
            assert!(workbench.error.is_none(), "{:?}", workbench.error);
            let draft = &workbench.component_drafts[component];
            assert_eq!(draft["stats"], json!({"speed":2.,"weight":3.}));
            assert_eq!(
                draft["slots"],
                json!([{"speed":2.,"weight":3.},{"speed":5.,"weight":3.}])
            );
            assert_eq!(draft["target"], json!(1));
            let point = output
                .shapes
                .iter()
                .find_map(|shape| match &shape.shape {
                    egui::Shape::Text(text) if text.galley.text() == "Apply fields" => {
                        Some(text.pos + text.galley.size() * 0.5)
                    }
                    _ => None,
                })
                .expect("ordinary Inspector Apply action");
            output.drop_without_applying_deltas();
            if matches!(change, "default-leaf" | "local-aggregate") {
                set_component_field(
                    workbench.component_drafts.get_mut(component).unwrap(),
                    "stats.weight",
                    json!(4.),
                )
                .unwrap();
            }
            if change == "local-aggregate" {
                workbench.component_drafts.get_mut(component).unwrap()["stats"]["note"] =
                    json!({"keep":[7,8]});
            }
            if change == "array-local-aggregate" {
                // A leaf at index 1 used to build [null, {"note": null}] locally,
                // replacing the inherited array and losing all its siblings.
                workbench.component_drafts.get_mut(component).unwrap()["slots"][1]["note"] =
                    Value::Null;
            }
            if change == "valid-null" {
                set_component_field(
                    workbench.component_drafts.get_mut(component).unwrap(),
                    "target",
                    Value::Null,
                )
                .unwrap();
            }
            for pressed in [true, false] {
                frame(
                    &mut workbench,
                    &mut document,
                    vec![
                        egui::Event::PointerMoved(point),
                        egui::Event::PointerButton {
                            pos: point,
                            button: egui::PointerButton::Primary,
                            pressed,
                            modifiers: Default::default(),
                        },
                    ],
                )
                .drop_without_applying_deltas();
            }
            assert!(workbench.error.is_none(), "{:?}", workbench.error);
            validate(&document);
            if change == "unchanged" {
                assert_eq!(document, authored_before, "Apply must not author a delta");
            }
            let path = artifacts.path().join(format!("{change}.json"));
            module_engine_project::save_document_with_backup(&path, &document).unwrap();
            let reopened = module_engine_project::read_document_strict(&path).unwrap();
            validate(&reopened);
            assert_eq!(reopened.engine_profile, authored_before.engine_profile);
            assert_eq!(reopened.engine_lock, authored_before.engine_lock);
            let game = reopened.game.as_ref().unwrap();
            assert_eq!(game.prefabs, authored_before.game.as_ref().unwrap().prefabs);
            let object = &game.scenes["empty"].objects[0];
            let entity = game
                .resolve_scene_with_registry("empty", &composition.systems)
                .unwrap()
                .remove(0);
            assert_eq!(entity.components[component]["stats"]["speed"], json!(2.));
            assert_eq!(
                entity.components[component]["stats"]["weight"],
                json!(if matches!(change, "default-leaf" | "local-aggregate") {
                    4.
                } else {
                    3.
                })
            );
            assert_eq!(
                entity.components[component]["target"],
                if change == "valid-null" {
                    Value::Null
                } else {
                    json!(1)
                }
            );
            assert_eq!(
                entity.components[component]["archive"],
                json!({"preserved":[9,8,7]})
            );
            if change == "local-aggregate" {
                assert_eq!(
                    object.components[component]["stats"],
                    json!({"speed":2.,"weight":4.,"note":{"keep":[7,8]}})
                );
                assert_eq!(
                    entity.components[component]["stats"],
                    object.components[component]["stats"]
                );
            } else if change == "array-local-aggregate" {
                let expected =
                    json!([{"speed":2.,"weight":3.},{"speed":5.,"weight":3.,"note":null}]);
                assert_eq!(object.components[component], json!({"slots":expected}));
                assert_eq!(entity.components[component]["slots"], expected);
                assert_eq!(
                    component_field(&entity.components[component], "slots.1.note"),
                    Some(&Value::Null),
                    "explicit null remains a present value, not a missing-field tombstone"
                );
                assert!(object.overrides.is_empty());
            } else {
                assert!(!object.components.contains_key(component));
                if change == "default-leaf" {
                    assert_eq!(
                        object.overrides,
                        BTreeMap::from([("audit.stats.stats.weight".into(), json!(4.))])
                    );
                } else if change == "valid-null" {
                    assert_eq!(
                        object.overrides,
                        BTreeMap::from([("audit.stats.target".into(), Value::Null)])
                    );
                }
            }
            assert!(workbench.host.is_none() && workbench.preview_host.is_none());
        }
    }

    #[test]
    fn inspector_apply_preserves_exact_opaque_members_after_save() {
        let (composition, mut document, profile) = exact_member_inspector_fixture();
        let object = &mut document
            .game
            .as_mut()
            .unwrap()
            .scenes
            .get_mut("empty")
            .unwrap()
            .objects[0];
        object.components.insert(
            "foo".into(),
            json!({
                "value":4.,
                "future.key":9,
                "future":{"key":10,"x.y":11,"x":{"y":12}},
                "settings.value":99,
                "settings":{"value":6},
                "same":{"key":6},
                "0":{"01":null,"1":"numeric object member"},
                "/~":{"":null,"a/b":"slash","a~b":"tilde"},
                "":null,
                "array":[{"a.b":3,"a":{"b":4}},null,{"0":null}]
            }),
        );
        object.components.insert(
            "archive.unavailable".into(),
            json!({"literal.key":[null,{"0":"preserved"}]}),
        );
        let archive = object.components["archive.unavailable"].clone();
        validate_inspector_fixture(&document, &composition, &profile);
        let mut before = document
            .game
            .as_ref()
            .unwrap()
            .resolve_scene_with_registry("empty", &composition.systems)
            .unwrap()
            .remove(0);
        let authored = document.clone();
        click_inspector_apply(&mut document, &composition, "foo", |_| {});
        assert_eq!(document, authored);
        click_inspector_apply(&mut document, &composition, "foo", |draft| {
            draft["value"] = json!(5.);
        });
        before.components.get_mut("foo").unwrap()["value"] = json!(5.);
        validate_inspector_fixture(&document, &composition, &profile);
        let artifacts = module_engine_script::TestArtifactGuard::new(
            &crate::project::source_root().join(".work/test-temp"),
            "inspector-exact-members",
        )
        .unwrap();
        let path = artifacts.path().join("opaque.json");
        module_engine_project::save_document_with_backup(&path, &document).unwrap();
        let reopened = module_engine_project::read_document_strict(&path).unwrap();
        validate_inspector_fixture(&reopened, &composition, &profile);
        let game = reopened.game.as_ref().unwrap();
        let after = game
            .resolve_scene_with_registry("empty", &composition.systems)
            .unwrap()
            .remove(0);
        assert_eq!(after.components["foo"], before.components["foo"]);
        assert_eq!(after.components["foo"]["future.key"], json!(9));
        assert_eq!(after.components["foo"]["future"]["key"], json!(10));
        assert_eq!(after.components["foo"]["settings.value"], json!(99));
        assert_eq!(after.components["foo"]["settings"]["value"], json!(6));
        assert_eq!(
            game.scenes["empty"].objects[0].overrides["foo.settings.value"],
            json!(6)
        );
        assert_eq!(after.components["foo"]["same.key"], json!(5));
        assert_eq!(after.components["foo"]["same"]["key"], json!(6));
        assert_eq!(after.components["foo"]["0"]["01"], Value::Null);
        assert_eq!(after.components["foo"]["/~"][""], Value::Null);
        assert_eq!(after.components["foo"]["array"][0]["a.b"], json!(3));
        assert_eq!(after.components["foo.bar"], before.components["foo.bar"]);
        assert_eq!(
            game.scenes["empty"].objects[0].components["archive.unavailable"],
            archive
        );
        assert_eq!(reopened.engine_profile, document.engine_profile);
        assert_eq!(reopened.engine_lock, document.engine_lock);
    }

    #[test]
    fn inspector_unchanged_owner_collision_preserves_prefab_inheritance_after_save() {
        for edit in [false, true] {
            let (composition, mut document, profile) = exact_member_inspector_fixture();
            let authored_before = document.clone();
            assert!(
                document.game.as_ref().unwrap().scenes["empty"].objects[0]
                    .components
                    .is_empty()
            );
            click_inspector_apply(&mut document, &composition, "foo", |draft| {
                if edit {
                    draft["bar"]["value"] = json!(3.);
                }
            });
            validate_inspector_fixture(&document, &composition, &profile);
            let object = &document.game.as_ref().unwrap().scenes["empty"].objects[0];
            if edit {
                assert_eq!(
                    object.components["foo"],
                    json!({"bar":{"value":3.,"sibling":7}})
                );
                assert!(object.overrides.is_empty());
            } else {
                assert_eq!(
                    document, authored_before,
                    "no-op Apply must preserve inheritance"
                );
                assert!(object.components.is_empty());
            }
            document
                .game
                .as_mut()
                .unwrap()
                .prefabs
                .get_mut("exact")
                .unwrap()
                .components
                .get_mut("foo")
                .unwrap()["bar"]["value"] = json!(11.);
            let artifacts = module_engine_script::TestArtifactGuard::new(
                &crate::project::source_root().join(".work/test-temp"),
                "inspector-owner-inheritance",
            )
            .unwrap();
            let path = artifacts.path().join(format!("edit-{edit}.json"));
            module_engine_project::save_document_with_backup(&path, &document).unwrap();
            let reopened = module_engine_project::read_document_strict(&path).unwrap();
            validate_inspector_fixture(&reopened, &composition, &profile);
            let game = reopened.game.as_ref().unwrap();
            let resolved = game
                .resolve_scene_with_registry("empty", &composition.systems)
                .unwrap()
                .remove(0);
            assert_eq!(
                resolved.components["foo"]["bar"]["value"],
                json!(if edit { 3. } else { 11. })
            );
            assert_eq!(resolved.components["foo"]["bar"]["sibling"], json!(7));
            assert_eq!(resolved.components["foo.bar"], json!({"value":8.}));
            if !edit {
                assert!(game.scenes["empty"].objects[0].components.is_empty());
            }
        }
    }

    // Bounded contract cases, not a second implementation of merge/ownership.
    fn inspector_json_property_cases() -> Vec<(String, &'static str, Value)> {
        let keys = ["literal.key", "0", "", "/~", "a/b", "a~b"];
        let payloads = [
            ("null", Value::Null),
            ("bool", json!(false)),
            ("number", json!(17)),
            ("string", json!("opaque asset://not-a-typed-reference")),
            ("empty-object", json!({})),
            ("empty-array", json!([])),
            (
                "members",
                json!({"a.b":3,"a":{"b":4},"0":{"01":null},"":null}),
            ),
            (
                "array",
                json!([{"a.b":3,"a":{"b":4}},null,[false,{"/~":null}]]),
            ),
        ];
        let mut cases = Vec::new();
        for (index, key) in keys.into_iter().enumerate() {
            for (label, payload) in &payloads {
                cases.push((format!("key-{index}-{label}"), key, payload.clone()));
            }
        }
        assert_eq!(cases.len(), 48);
        cases
    }

    fn inspector_json_property_fixture(
        key: &str,
        payload: &Value,
    ) -> (
        CompositionContext,
        GraphDocument,
        module_engine_project::EngineProfile,
    ) {
        let (composition, mut document, profile) = exact_member_inspector_fixture();
        let game = document.game.as_mut().unwrap();
        let foo = game
            .prefabs
            .get_mut("exact")
            .unwrap()
            .components
            .get_mut("foo")
            .unwrap();
        foo.as_object_mut()
            .unwrap()
            .insert(key.into(), payload.clone());
        foo["literal"] = json!({"key":"distinct nested member"});
        foo["bar"]["opaque"] = payload.clone();
        game.scenes.get_mut("empty").unwrap().objects[0]
            .components
            .insert(
                "archive.unavailable".into(),
                json!({"payload":payload,"path":"asset://not-a-typed-reference"}),
            );
        validate_inspector_fixture(&document, &composition, &profile);
        (composition, document, profile)
    }

    fn save_reopen_inspector_property(
        path: &Path,
        document: &GraphDocument,
        composition: &CompositionContext,
        profile: &module_engine_project::EngineProfile,
    ) -> GraphDocument {
        module_engine_project::save_document_with_backup(path, document).unwrap();
        let reopened = module_engine_project::read_document_strict(path).unwrap();
        assert_eq!(&reopened, document, "{}", path.display());
        validate_inspector_fixture(&reopened, composition, profile);
        reopened
    }

    #[test]
    fn inspector_noop_apply_respects_sparse_local_values_without_a_prefab() {
        let (composition, mut document, profile) =
            inspector_json_property_fixture("Exact.Key", &json!({"0":null,"big":u64::MAX}));
        let game = document.game.as_mut().unwrap();
        let object = &mut game.scenes.get_mut("empty").unwrap().objects[0];
        object.prefab = None;
        let raw = json!({"Exact.Key":{"0":null,"big":u64::MAX},"negative_zero":-0.0});
        object.components.insert("foo".into(), raw.clone());
        validate_inspector_fixture(&document, &composition, &profile);

        click_inspector_apply(&mut document, &composition, "foo", |_| {});
        let game = document.game.as_ref().unwrap();
        let object = &game.scenes["empty"].objects[0];
        assert!(same_component_json(
            object.components.get("foo"),
            Some(&raw)
        ));
        assert!(object.overrides.is_empty());
        let entity = game
            .resolve_scene_with_registry("empty", &composition.systems)
            .unwrap()
            .remove(0);
        assert!(entity.components["foo"].get("value").is_some());
        assert!(object.components["foo"].get("value").is_none());
    }

    #[test]
    fn inspector_generated_noop_apply_preserves_authored_json_after_save() {
        let artifacts = module_engine_script::TestArtifactGuard::new(
            &crate::project::source_root().join(".work/test-temp"),
            "inspector-generated-noop",
        )
        .unwrap();
        for (case, key, payload) in inspector_json_property_cases() {
            let (composition, mut document, profile) =
                inspector_json_property_fixture(key, &payload);
            // This member is deliberately local and absent from the prefab;
            // otherwise an unchanged inherited payload need not be serialized
            // by Apply, leaving exact-key reconstruction untested.
            let authored_local = Value::Object(serde_json::Map::from_iter([(
                key.to_owned(),
                payload.clone(),
            )]));
            {
                let game = document.game.as_mut().unwrap();
                game.prefabs
                    .get_mut("exact")
                    .unwrap()
                    .components
                    .get_mut("foo")
                    .unwrap()
                    .as_object_mut()
                    .unwrap()
                    .remove(key);
                game.scenes.get_mut("empty").unwrap().objects[0]
                    .components
                    .insert("foo".into(), authored_local.clone());
            }
            validate_inspector_fixture(&document, &composition, &profile);
            let before = document.clone();
            // foo is the first visible component in this fixture. The positive
            // edit control below proves that this helper executes its Apply.
            click_inspector_apply(&mut document, &composition, "foo", |_| {});
            assert_eq!(document, before, "no authored delta: {case}");
            let reopened = save_reopen_inspector_property(
                &artifacts.path().join(format!("{case}.json")),
                &document,
                &composition,
                &profile,
            );
            let game = reopened.game.as_ref().unwrap();
            let object = &game.scenes["empty"].objects[0];
            let entity = game
                .resolve_scene_with_registry("empty", &composition.systems)
                .unwrap()
                .remove(0);
            assert_eq!(
                object.components.get("foo"),
                Some(&authored_local),
                "{case}"
            );
            assert!(object.overrides.is_empty(), "{case}");
            // get() distinguishes a present null from an absent member.
            assert_eq!(entity.components["foo"].get(key), Some(&payload), "{case}");
            assert_eq!(
                entity.components["foo"]["bar"].get("opaque"),
                Some(&payload),
                "{case}"
            );
            assert_eq!(
                entity.components["foo"]["literal"]["key"],
                json!("distinct nested member")
            );
            assert_eq!(entity.components["foo.bar"], json!({"value":8.}), "{case}");
            assert_eq!(
                object.components["archive.unavailable"].get("payload"),
                Some(&payload),
                "{case}"
            );
        }
    }

    #[test]
    fn inspector_generated_noop_apply_keeps_future_prefab_inheritance_after_save() {
        let artifacts = module_engine_script::TestArtifactGuard::new(
            &crate::project::source_root().join(".work/test-temp"),
            "inspector-generated-inheritance",
        )
        .unwrap();
        for (case, key, payload) in inspector_json_property_cases() {
            let (composition, mut document, profile) =
                inspector_json_property_fixture(key, &payload);
            let before = document.clone();
            click_inspector_apply(&mut document, &composition, "foo", |_| {});
            assert_eq!(document, before, "no authored delta: {case}");
            let future = json!({"future.marker":case,"present-null":null});
            let foo = document
                .game
                .as_mut()
                .unwrap()
                .prefabs
                .get_mut("exact")
                .unwrap()
                .components
                .get_mut("foo")
                .unwrap();
            foo.as_object_mut()
                .unwrap()
                .insert(key.into(), future.clone());
            foo["value"] = json!(11.);
            foo["settings"] = json!({"value":6});
            foo["bar"]["value"] = json!(11.);
            foo["bar"]["opaque"] = future.clone();
            let reopened = save_reopen_inspector_property(
                &artifacts.path().join(format!("{case}.json")),
                &document,
                &composition,
                &profile,
            );
            let game = reopened.game.as_ref().unwrap();
            let object = &game.scenes["empty"].objects[0];
            let entity = game
                .resolve_scene_with_registry("empty", &composition.systems)
                .unwrap()
                .remove(0);
            assert!(!object.components.contains_key("foo"), "{case}");
            assert!(object.overrides.is_empty(), "{case}");
            assert_eq!(entity.components["foo"].get(key), Some(&future), "{case}");
            assert_eq!(
                entity.components["foo"]["bar"].get("opaque"),
                Some(&future),
                "{case}"
            );
            assert_eq!(entity.components["foo"]["value"], json!(11.), "{case}");
            assert_eq!(
                entity.components["foo"]["settings"]["value"],
                json!(6),
                "{case}"
            );
            assert_eq!(
                entity.components["foo"]["bar"]["value"],
                json!(11.),
                "{case}"
            );
            assert_eq!(
                entity.components["foo"]["bar"]["sibling"],
                json!(7),
                "{case}"
            );
            assert_eq!(entity.components["foo.bar"], json!({"value":8.}), "{case}");
            assert_eq!(
                object.components["archive.unavailable"].get("payload"),
                Some(&payload),
                "{case}"
            );
        }
    }

    #[test]
    fn inspector_generated_apply_positive_controls_keep_intentional_local_values() {
        let artifacts = module_engine_script::TestArtifactGuard::new(
            &crate::project::source_root().join(".work/test-temp"),
            "inspector-generated-controls",
        )
        .unwrap();
        let payload = json!({"exact.key":[null,{"0":null}],"exact":{"key":false}});
        for action in ["edit-field", "existing-override", "edit-opaque"] {
            let (composition, mut document, profile) =
                inspector_json_property_fixture("literal.key", &payload);
            if action == "existing-override" {
                document
                    .game
                    .as_mut()
                    .unwrap()
                    .scenes
                    .get_mut("empty")
                    .unwrap()
                    .objects[0]
                    .overrides
                    .insert("foo.value".into(), json!(7.));
            }
            let before = document.clone();
            click_inspector_apply(&mut document, &composition, "foo", |draft| match action {
                "edit-field" => draft["value"] = json!(9.),
                "edit-opaque" => draft["bar"]["value"] = json!(3.),
                _ => {}
            });
            validate_inspector_fixture(&document, &composition, &profile);
            if action == "existing-override" {
                assert_eq!(
                    document, before,
                    "existing local override is not a new edit"
                );
            } else {
                assert_ne!(
                    document, before,
                    "real Inspector Apply must execute: {action}"
                );
            }
            let future = json!({"new.key":null});
            let foo = document
                .game
                .as_mut()
                .unwrap()
                .prefabs
                .get_mut("exact")
                .unwrap()
                .components
                .get_mut("foo")
                .unwrap();
            foo["value"] = json!(11.);
            foo["bar"]["value"] = json!(11.);
            foo["bar"]["opaque"] = future.clone();
            foo["literal.key"] = future.clone();
            let reopened = save_reopen_inspector_property(
                &artifacts.path().join(format!("{action}.json")),
                &document,
                &composition,
                &profile,
            );
            let game = reopened.game.as_ref().unwrap();
            let object = &game.scenes["empty"].objects[0];
            let entity = game
                .resolve_scene_with_registry("empty", &composition.systems)
                .unwrap()
                .remove(0);
            assert_eq!(
                entity.components["foo"].get("literal.key"),
                Some(&future),
                "{action}"
            );
            assert_eq!(
                entity.components["foo.bar"],
                json!({"value":8.}),
                "{action}"
            );
            assert_eq!(
                object.components["archive.unavailable"].get("payload"),
                Some(&payload),
                "{action}"
            );
            match action {
                "edit-opaque" => {
                    let local_bar = json!({"value":3.,"sibling":7,"opaque":payload});
                    assert_eq!(
                        object.components["foo"],
                        json!({"bar":local_bar}),
                        "{action}"
                    );
                    assert_eq!(entity.components["foo"]["bar"], local_bar, "{action}");
                    assert_eq!(entity.components["foo"]["value"], json!(11.));
                    assert!(object.overrides.is_empty());
                }
                _ => {
                    let expected = json!(if action == "edit-field" { 9. } else { 7. });
                    assert!(!object.components.contains_key("foo"), "{action}");
                    assert_eq!(
                        object.overrides.get("foo.value"),
                        Some(&expected),
                        "{action}"
                    );
                    assert_eq!(entity.components["foo"]["value"], expected, "{action}");
                    assert_eq!(
                        entity.components["foo"]["bar"].get("opaque"),
                        Some(&future),
                        "{action}"
                    );
                }
            }
        }
    }

    fn exact_member_inspector_fixture() -> (
        CompositionContext,
        GraphDocument,
        module_engine_project::EngineProfile,
    ) {
        struct Noop;
        impl ExecutableSystem for Noop {
            fn step(&mut self, _: &mut SystemContext<'_>, _: &mut Value) -> Result<(), String> {
                Ok(())
            }
        }
        let mut systems = SystemRegistry::builtin();
        for (id, owner, default) in [
            ("foo", "review.exact.foo", 1.),
            ("foo.bar", "review.exact.bar", 8.),
        ] {
            let mut defaults = json!({"value":default});
            let mut fields = vec![PropertySchema {
                id: format!("{id}.value"),
                label: "Value".into(),
                scope: PropertyScope::Component {
                    component: id.into(),
                },
                value_type: PropertyType::Number { min: 0., max: 100. },
                default: json!(default),
                requires_modules: vec![],
                requires_components: vec![],
            }];
            if id == "foo" {
                defaults["settings"] = json!({"value":2});
                fields.push(PropertySchema {
                    id: "foo.settings.value".into(),
                    label: "Registered nested value".into(),
                    scope: PropertyScope::Component {
                        component: id.into(),
                    },
                    value_type: PropertyType::Number { min: 0., max: 100. },
                    default: json!(2),
                    requires_modules: vec![],
                    requires_components: vec![],
                });
            }
            systems
                .components_mut()
                .register(ComponentSchema {
                    id: id.into(),
                    owner_module: owner.into(),
                    version: "1".into(),
                    label: id.into(),
                    defaults,
                    fields,
                    requires_modules: vec![],
                    requires_components: vec![],
                })
                .unwrap();
            systems
                .register(
                    SystemDescriptor {
                        id: owner.into(),
                        state_schema: format!("{owner}/1"),
                        components: vec![id.into()],
                        ports: vec![],
                        requires: vec![],
                    },
                    |_| Ok(Box::new(Noop)),
                )
                .unwrap();
        }
        let composition = CompositionContext::new(ModuleRegistry::builtin(), systems).unwrap();
        let mut document = source_document();
        let game = document.game.as_mut().unwrap();
        game.execution.stages[0].nodes = ["review.exact.foo", "review.exact.bar"]
            .into_iter()
            .map(|owner| SystemNode {
                id: owner.into(),
                module: owner.into(),
                params: Value::Null,
                bindings: BTreeMap::new(),
                after: vec![],
            })
            .collect();
        game.prefabs.insert(
            "exact".into(),
            Prefab {
                color: [255; 4],
                components: BTreeMap::from([
                    (
                        "foo".into(),
                        json!({"value":1.,"bar":{"value":2.,"sibling":7},"same.key":5}),
                    ),
                    ("foo.bar".into(), json!({"value":8.})),
                ]),
            },
        );
        game.scenes.get_mut("empty").unwrap().objects[0].prefab = Some("exact".into());
        let profile = crate::engine_profiles::from_blueprint(
            &document,
            &composition,
            crate::engine_profiles::ProfileKind::Neutral,
        )
        .unwrap();
        crate::engine_profiles::attach(&mut document, &composition, &profile).unwrap();
        validate_inspector_fixture(&document, &composition, &profile);
        (composition, document, profile)
    }

    fn validate_inspector_fixture(
        document: &GraphDocument,
        composition: &CompositionContext,
        profile: &module_engine_project::EngineProfile,
    ) {
        profile
            .validate_with_sdk(document, composition, Some(&SdkIdentity::current()))
            .unwrap();
        let errors: Vec<_> = composition
            .validate_document(document)
            .into_iter()
            .filter(|diagnostic| diagnostic.severity == Severity::Error)
            .collect();
        assert!(errors.is_empty(), "{errors:?}");
        composition.validate_game(document).unwrap();
    }

    fn click_inspector_apply(
        document: &mut GraphDocument,
        composition: &CompositionContext,
        component: &str,
        edit: impl FnOnce(&mut Value),
    ) {
        let mut workbench = GameWorkbench::default();
        workbench.scene = "empty".into();
        workbench.select(Some(1));
        let ctx = egui::Context::default();
        ctx.all_styles_mut(|style| style.animation_time = 0.);
        let frame = |workbench: &mut GameWorkbench, document: &mut GraphDocument, events| {
            ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        Vec2::new(1200., 1600.),
                    )),
                    events,
                    ..Default::default()
                },
                |ui| {
                    workbench.inspector_ui_with_composition(ui, document, composition);
                },
            )
        };
        let output = frame(&mut workbench, document, vec![]);
        assert!(workbench.error.is_none(), "{:?}", workbench.error);
        let point = output
            .shapes
            .iter()
            .find_map(|shape| match &shape.shape {
                egui::Shape::Text(text) if text.galley.text() == "Apply fields" => {
                    Some(text.pos + text.galley.size() * 0.5)
                }
                _ => None,
            })
            .expect("ordinary Inspector Apply button");
        output.drop_without_applying_deltas();
        edit(workbench.component_drafts.get_mut(component).unwrap());
        for pressed in [true, false] {
            frame(
                &mut workbench,
                document,
                vec![
                    egui::Event::PointerMoved(point),
                    egui::Event::PointerButton {
                        pos: point,
                        button: egui::PointerButton::Primary,
                        pressed,
                        modifiers: Default::default(),
                    },
                ],
            )
            .drop_without_applying_deltas();
        }
        assert!(workbench.error.is_none(), "{:?}", workbench.error);
        assert!(workbench.host.is_none() && workbench.preview_host.is_none());
    }

    #[test]
    fn inspector_apply_and_inherit_preserve_longer_component_owners_after_save() {
        struct Noop;
        impl ExecutableSystem for Noop {
            fn step(&mut self, _: &mut SystemContext<'_>, _: &mut Value) -> Result<(), String> {
                Ok(())
            }
        }
        let artifacts = module_engine_script::TestArtifactGuard::new(
            &crate::project::source_root().join(".work/test-temp"),
            "inspector-prefix-owners",
        )
        .unwrap();
        for availability in ["active", "inactive", "unknown"] {
            let mut installed = crate::host::composition_at(Path::new(".")).unwrap();
            for (id, owner) in [("foo", "review.foo"), ("foo.bar", "review.bar")] {
                if id == "foo.bar" && availability == "unknown" {
                    continue;
                }
                installed
                    .systems
                    .components_mut()
                    .register(ComponentSchema {
                        id: id.into(),
                        owner_module: owner.into(),
                        version: "1".into(),
                        label: id.into(),
                        defaults: json!({"value":1.}),
                        fields: vec![PropertySchema {
                            id: format!("{id}.value"),
                            label: "Value".into(),
                            scope: PropertyScope::Component {
                                component: id.into(),
                            },
                            value_type: PropertyType::Number { min: 0., max: 20. },
                            default: json!(1.),
                            requires_modules: vec![],
                            requires_components: vec![],
                        }],
                        requires_modules: vec![],
                        requires_components: vec![],
                    })
                    .unwrap();
                installed
                    .systems
                    .register(
                        SystemDescriptor {
                            id: owner.into(),
                            state_schema: format!("{owner}/1"),
                            components: vec![id.into()],
                            ports: vec![],
                            requires: vec![],
                        },
                        |_| Ok(Box::new(Noop)),
                    )
                    .unwrap();
            }
            let composition =
                CompositionContext::new(installed.modules, installed.systems).unwrap();
            for location in ["prefab", "local", "mixed"] {
                for action in ["Apply fields", "Inherit defaults"] {
                    let mut document = source_document();
                    let game = document.game.as_mut().unwrap();
                    game.execution.stages[0].nodes = ["review.foo", "review.bar"]
                        .into_iter()
                        .filter(|owner| *owner == "review.foo" || availability == "active")
                        .map(|owner| SystemNode {
                            id: owner.into(),
                            module: owner.into(),
                            params: json!({}),
                            bindings: BTreeMap::new(),
                            after: vec![],
                        })
                        .collect();
                    let mut prefab = Prefab {
                        color: [255; 4],
                        components: BTreeMap::from([(
                            "foo".into(),
                            json!({"value":1.,"bar":{"value":2.}}),
                        )]),
                    };
                    if location != "local" {
                        prefab
                            .components
                            .insert("foo.bar".into(), json!({"value":2.,"archive":"preserved"}));
                    }
                    game.prefabs.insert("prefix".into(), prefab);
                    let object = &mut game.scenes.get_mut("empty").unwrap().objects[0];
                    object.prefab = Some("prefix".into());
                    object
                        .components
                        .insert("foo".into(), json!({"value":4.,"bar":{"value":3.}}));
                    if location != "prefab" {
                        object
                            .components
                            .insert("foo.bar".into(), json!({"value":6.,"local_archive":[7,8]}));
                    }
                    object.overrides = BTreeMap::from([
                        ("foo.value".into(), json!(5.)),
                        ("foo.bar.value".into(), json!(9.)),
                        ("color".into(), json!([42, 43, 44, 255])),
                    ]);
                    let sibling_local = object.components.get("foo.bar").cloned();
                    assert_eq!(
                        component_value(object, game.prefabs.get("prefix"), "foo"),
                        json!({"value":5.,"bar":{"value":3.}}),
                        "the longer override must not leak into the shorter draft"
                    );
                    let profile = crate::engine_profiles::from_blueprint(
                        &document,
                        &composition,
                        crate::engine_profiles::ProfileKind::Neutral,
                    )
                    .unwrap();
                    crate::engine_profiles::attach(&mut document, &composition, &profile).unwrap();
                    let validate = |document: &GraphDocument| {
                        profile
                            .validate_with_sdk(
                                document,
                                &composition,
                                Some(&SdkIdentity::current()),
                            )
                            .unwrap();
                        let errors: Vec<_> = composition
                            .validate_document(document)
                            .into_iter()
                            .filter(|diagnostic| diagnostic.severity == Severity::Error)
                            .collect();
                        assert!(errors.is_empty(), "{errors:?}");
                    };
                    validate(&document);
                    composition.validate_game(&document).unwrap();
                    let mut workbench = GameWorkbench::default();
                    workbench.scene = "empty".into();
                    workbench.select(Some(1));
                    let ctx = egui::Context::default();
                    ctx.all_styles_mut(|style| style.animation_time = 0.);
                    let frame = |workbench: &mut GameWorkbench,
                                 document: &mut GraphDocument,
                                 events| {
                        ctx.run_ui(
                            egui::RawInput {
                                screen_rect: Some(egui::Rect::from_min_size(
                                    egui::Pos2::ZERO,
                                    Vec2::new(1200., 1600.),
                                )),
                                events,
                                ..Default::default()
                            },
                            |ui| {
                                workbench.inspector_ui_with_composition(ui, document, &composition);
                            },
                        )
                    };
                    let output = frame(&mut workbench, &mut document, vec![]);
                    assert!(workbench.error.is_none(), "{:?}", workbench.error);
                    let point = output
                        .shapes
                        .iter()
                        .find_map(|shape| match &shape.shape {
                            egui::Shape::Text(text) if text.galley.text() == action => {
                                Some(text.pos + text.galley.size() * 0.5)
                            }
                            _ => None,
                        })
                        .expect("ordinary Inspector action");
                    output.drop_without_applying_deltas();
                    workbench.component_drafts.get_mut("foo").unwrap()["value"] = json!(3.);
                    for pressed in [true, false] {
                        frame(
                            &mut workbench,
                            &mut document,
                            vec![
                                egui::Event::PointerMoved(point),
                                egui::Event::PointerButton {
                                    pos: point,
                                    button: egui::PointerButton::Primary,
                                    pressed,
                                    modifiers: Default::default(),
                                },
                            ],
                        )
                        .drop_without_applying_deltas();
                    }
                    composition.validate_game(&document).unwrap();
                    validate(&document);
                    let path = artifacts
                        .path()
                        .join(format!("{availability}-{location}-{action}.json"));
                    module_engine_project::save_document_with_backup(&path, &document).unwrap();
                    let reopened = module_engine_project::read_document_strict(&path).unwrap();
                    composition.validate_game(&reopened).unwrap();
                    validate(&reopened);
                    let game = reopened.game.as_ref().unwrap();
                    let object = &game.scenes["empty"].objects[0];
                    assert_eq!(
                        object.overrides["foo.bar.value"],
                        json!(9.),
                        "{availability} {location} {action}"
                    );
                    assert_eq!(object.overrides["color"], json!([42, 43, 44, 255]));
                    assert_eq!(object.components.get("foo.bar"), sibling_local.as_ref());
                    let entity = game.resolve_scene("empty").unwrap().remove(0);
                    assert_eq!(entity.components["foo.bar"]["value"], json!(9.));
                    assert_eq!(
                        entity.components["foo"]["bar"]["value"],
                        json!(if action == "Apply fields" { 3. } else { 2. })
                    );
                    assert_eq!(
                        entity.components["foo"]["value"],
                        json!(if action == "Apply fields" { 3. } else { 1. })
                    );
                }
            }
        }
    }

    #[test]
    fn local_component_apply_and_remove_clear_only_their_owned_overrides() {
        let mut object = AuthoredObject::new(WorldObject {
            id: 1,
            parent: None,
            transform: Transform::default(),
            color: [255; 4],
        });
        object.components = BTreeMap::from([
            ("foo".into(), json!({"value":1.})),
            ("foo.bar".into(), json!({"value":2.})),
        ]);
        object.overrides = BTreeMap::from([
            ("foo.value".into(), json!(5.)),
            ("foo.bar.value".into(), json!(9.)),
        ]);
        apply_component(&mut object, None, "foo", json!({"value":3.}));
        assert_eq!(component_value(&object, None, "foo"), json!({"value":3.}));
        reset_component(&mut object, None, "foo");
        assert_eq!(
            object.overrides,
            BTreeMap::from([("foo.bar.value".into(), json!(9.))])
        );
        assert_eq!(
            object.components,
            BTreeMap::from([("foo.bar".into(), json!({"value":2.}))])
        );
    }

    #[test]
    fn namespaced_vector_field_overrides_preserve_other_template_defaults_and_unknown_data() {
        let composition = source_composition();
        let mut document = source_document();
        let game = document.game.as_mut().unwrap();
        let base = Prefab {
            color: [255; 4],
            components: BTreeMap::from([("example.stats".into(), source_schema().defaults)]),
        };
        game.prefabs.insert("stats".into(), base.clone());
        let object = &mut game.scenes.get_mut("empty").unwrap().objects[0];
        object.prefab = Some("stats".into());
        object
            .components
            .insert("future.archive".into(), json!({"keep":[9,8,7]}));
        let mut value = component_value(object, Some(&base), "example.stats");
        value["unregistered"] = json!({"preserve":true});
        set_component_field(&mut value, "offset.1", json!(9.)).unwrap();
        apply_component(object, Some(&base), "example.stats", value);
        assert_eq!(object.overrides["example.stats.offset.1"], json!(9.));
        assert!(!object.overrides.contains_key("example.stats.offset"));
        game.prefabs
            .get_mut("stats")
            .unwrap()
            .components
            .get_mut("example.stats")
            .unwrap()["offset"] = json!([7., 2., 8.]);
        let restored: GraphDocument =
            serde_json::from_slice(&serde_json::to_vec(&document).unwrap()).unwrap();
        let entity = restored
            .game
            .as_ref()
            .unwrap()
            .resolve_scene_with_registry("empty", &composition.systems)
            .unwrap()
            .remove(0);
        assert_eq!(
            entity.components["example.stats"]["offset"],
            json!([7., 9., 8.])
        );
        assert_eq!(
            entity.components["example.stats"]["unregistered"],
            json!({"preserve":true})
        );
        assert_eq!(entity.components["future.archive"], json!({"keep":[9,8,7]}));
        let mut object = restored.game.as_ref().unwrap().scenes["empty"].objects[0].clone();
        reset_component(&mut object, Some(&base), "example.stats");
        assert!(
            !object
                .overrides
                .keys()
                .any(|key| key.starts_with("example.stats."))
        );
        assert_eq!(object.components["future.archive"], json!({"keep":[9,8,7]}));
    }

    #[test]
    fn schema_reference_choices_filter_actual_components_and_declared_file_kinds() {
        let entity = |id, components| GameEntity {
            object: WorldObject {
                id,
                parent: None,
                transform: Transform::default(),
                color: [255; 4],
            },
            components,
            references: BTreeMap::new(),
        };
        let entities = vec![
            entity(1, BTreeMap::new()),
            entity(
                2,
                BTreeMap::from([("example.stats".into(), source_schema().defaults)]),
            ),
        ];
        assert_eq!(
            object_reference_choices(
                &entities,
                &["example.stats".into()],
                &BTreeSet::from(["example.stats".into()])
            ),
            vec![2]
        );
        assert!(
            object_reference_choices(&entities, &["example.stats".into()], &BTreeSet::new())
                .is_empty()
        );
        let mut manifest = module_engine_project::AssetManifest::default();
        for (id, path) in [
            ("portrait", "assets/portrait.PNG"),
            ("sound", "assets/hit.wav"),
            ("other", "assets/data.custom"),
        ] {
            manifest.assets.insert(
                id.into(),
                module_engine_project::AssetEntry {
                    path: path.into(),
                    sha256: "hash".into(),
                    dependencies: vec![],
                },
            );
        }
        assert_eq!(
            asset_reference_choices(&manifest, &["png".into()]),
            vec![("asset://portrait".into(), "assets/portrait.PNG".into())]
        );
        assert_eq!(
            asset_reference_choices(&manifest, &["custom".into()]),
            vec![("asset://other".into(), "assets/data.custom".into())]
        );
        assert_eq!(asset_reference_choices(&manifest, &[]).len(), 3);
    }

    #[test]
    fn typed_schema_editor_renders_declared_fields_and_keeps_unknown_values_unchanged() {
        let mut schema = source_schema();
        let mut hidden = schema.fields[0].clone();
        hidden.id = "example.stats.hidden".into();
        hidden.label = "Unavailable field".into();
        hidden.requires_modules = vec!["not.active".into()];
        schema.fields.push(hidden);
        let mut value = schema.defaults.clone();
        value["unknown"] = json!({"preserve":[true,42]});
        let original = value.clone();
        let modules = BTreeSet::new();
        let attached = BTreeSet::from([schema.id.clone()]);
        let manifest = module_engine_project::AssetManifest::default();
        let fields = ComponentEditorContext {
            modules: &modules,
            components: &attached,
            entities: &[],
            manifest: &manifest,
        };
        let output = egui::Context::default().run_ui(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    Vec2::new(1000., 1000.),
                )),
                ..Default::default()
            },
            |ui| {
                component_editor(ui, &schema, &mut value, &attached, &fields);
            },
        );
        for label in [
            "Travel speed",
            "Movement mode",
            "Enabled",
            "Title",
            "Offset X",
            "Offset Y",
            "Offset Z",
            "Target",
            "Portrait",
        ] {
            assert!(output.shapes.iter().any(|shape| matches!(&shape.shape, egui::Shape::Text(text) if text.galley.text() == label)), "missing schema label {label}");
        }
        assert!(!output.shapes.iter().any(|shape| matches!(&shape.shape, egui::Shape::Text(text) if text.galley.text() == "Unavailable field" || text.galley.text() == "unknown")));
        assert_eq!(value, original);
        output.drop_without_applying_deltas();
    }

    #[test]
    fn game_rust_editor_shows_its_own_errors_and_applies_reset_and_migration_to_game_slots() {
        module_engine_script::requires_offline_sdk!();
        crate::requires_editor_vulkan!();
        let root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../..")
            .canonicalize()
            .unwrap();
        let id = "game-controller";
        let first = "// module-engine-state: {\"schema\":\"ui.a\",\"initial\":{\"ticks\":0}}\nfn update(ctx: &mut ScriptContext) { ctx.state[\"ticks\"] = serde_json::json!(ctx.state[\"ticks\"].as_u64().unwrap() + 1); }";
        let second = first.replace("ui.a", "ui.b");
        let third = first.replace("ui.a", "ui.c");
        let mut document = native_test_document();
        document.custom_sources.insert(id.into(), first.into());
        let mut workbench = GameWorkbench::default();
        workbench
            .ensure(&document, &root, Some(&root), WorldKind::Ecs)
            .unwrap();
        workbench.tick(1. / 60., true).unwrap();
        let old_state = workbench.host.as_ref().unwrap().slots[id]
            .lock()
            .unwrap()
            .state()
            .unwrap();
        let compiler = ScriptCompiler::new(root.clone(), root.join(".work/game-ui-custom-state"));
        let candidate = compiler.compile_kind(&second, ScriptKind::Update).unwrap();
        let (send, receiver) = mpsc::channel();
        send.send(Ok(candidate)).unwrap();
        workbench.pending = Some((id.into(), receiver));
        workbench.tick(0., false).unwrap();
        assert!(workbench.rejected.is_some());
        assert_eq!(
            workbench.host.as_ref().unwrap().slots[id]
                .lock()
                .unwrap()
                .state()
                .unwrap(),
            old_state
        );
        assert!(
            workbench
                .apply_rejected_custom(id, &third, None)
                .unwrap_err()
                .contains("stale")
        );
        let ctx = egui::Context::default();
        ctx.all_styles_mut(|style| style.animation_time = 0.);
        let frame = |workbench: &mut GameWorkbench, source: &str, events| {
            ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        Vec2::new(1100., 900.),
                    )),
                    events,
                    ..Default::default()
                },
                |ui| workbench.custom_editor_ui(ui, id, Some(source), Some(&root)),
            )
        };
        let output = frame(&mut workbench, &second, vec![]);
        assert!(output.shapes.iter().any(|shape| matches!(&shape.shape, egui::Shape::Text(text) if text.galley.text().contains("previous compiled version"))));
        let point = output
            .shapes
            .iter()
            .find_map(|shape| match &shape.shape {
                egui::Shape::Text(text) if text.galley.text() == "Apply with state reset" => {
                    Some(text.pos + text.galley.size() * 0.5)
                }
                _ => None,
            })
            .expect("Game reset is available in the shared Rust UI");
        output.drop_without_applying_deltas();
        for pressed in [true, false] {
            frame(
                &mut workbench,
                &second,
                vec![
                    egui::Event::PointerMoved(point),
                    egui::Event::PointerButton {
                        pos: point,
                        button: egui::PointerButton::Primary,
                        pressed,
                        modifiers: Default::default(),
                    },
                ],
            )
            .drop_without_applying_deltas();
        }
        assert!(workbench.rejected.is_none());
        assert_eq!(
            workbench.host.as_ref().unwrap().slots[id]
                .lock()
                .unwrap()
                .source(),
            second
        );
        assert_eq!(
            workbench.host.as_ref().unwrap().slots[id]
                .lock()
                .unwrap()
                .state()
                .unwrap(),
            json!({"ticks":0})
        );
        workbench.rejected = Some((
            id.into(),
            compiler.compile_kind(&third, ScriptKind::Update).unwrap(),
        ));
        assert!(
            workbench
                .apply_rejected_custom(id, &third, Some(json!({"ticks":"wrong"})))
                .is_err()
        );
        assert_eq!(
            workbench.host.as_ref().unwrap().slots[id]
                .lock()
                .unwrap()
                .source(),
            second
        );
        workbench
            .apply_rejected_custom(id, &third, Some(json!({"ticks":37})))
            .unwrap();
        assert_eq!(
            workbench.host.as_ref().unwrap().slots[id]
                .lock()
                .unwrap()
                .state()
                .unwrap(),
            json!({"ticks":37})
        );
        let (send, receiver) = mpsc::channel();
        send.send(Err("Game compiler diagnostic from its own backend".into()))
            .unwrap();
        workbench.pending = Some((id.into(), receiver));
        workbench.tick(0., false).unwrap();
        let output = frame(&mut workbench, &third, vec![]);
        assert!(output.shapes.iter().any(|shape| matches!(&shape.shape, egui::Shape::Text(text) if text.galley.text() == "Game compiler diagnostic from its own backend")));
        output.drop_without_applying_deltas();
        let (_send, receiver) = mpsc::channel();
        workbench.pending = Some((id.into(), receiver));
        let previous_error = workbench.error.clone();
        let output = frame(&mut workbench, &third, vec![]);
        let apply = output
            .shapes
            .iter()
            .find_map(|shape| match &shape.shape {
                egui::Shape::Text(text) if text.galley.text() == "Apply Rust" => {
                    Some(text.pos + text.galley.size() * 0.5)
                }
                _ => None,
            })
            .unwrap();
        output.drop_without_applying_deltas();
        for pressed in [true, false] {
            frame(
                &mut workbench,
                &third,
                vec![
                    egui::Event::PointerMoved(apply),
                    egui::Event::PointerButton {
                        pos: apply,
                        button: egui::PointerButton::Primary,
                        pressed,
                        modifiers: Default::default(),
                    },
                ],
            )
            .drop_without_applying_deltas();
        }
        assert!(workbench.pending.is_some());
        assert_eq!(
            workbench.error, previous_error,
            "disabled Apply must not submit or overwrite the pending operation"
        );
    }
    #[test]
    fn scene_copy_template_creation_and_instance_fields_survive_save_and_template_edits() {
        let mut game = GameProject::demo();
        let copied = create_scene(&mut game, "arena", "another", true).unwrap();
        assert_eq!(game.scenes[&copied].objects, game.scenes["arena"].objects);
        let entity = game
            .resolve_scene("arena")
            .unwrap()
            .into_iter()
            .find(|entity| entity.object.id == 10)
            .unwrap();
        let template = create_template(&mut game, "arena", &entity, "linked").unwrap();
        let base = game.prefabs[&template].clone();
        let object = game
            .scenes
            .get_mut("arena")
            .unwrap()
            .objects
            .iter_mut()
            .find(|o| o.object.id == 10)
            .unwrap();
        apply_component(
            object,
            Some(&base),
            "health",
            json!({"maximum":100.,"current":36.}),
        );
        assert_eq!(object.overrides["health.maximum"], 100.);
        assert!(!object.components.contains_key("health"));
        game.prefabs
            .get_mut(&template)
            .unwrap()
            .components
            .get_mut("health")
            .unwrap()["maximum"] = json!(60.);
        game.scenes
            .get_mut("arena")
            .unwrap()
            .objects
            .iter_mut()
            .find(|o| o.object.id == 11)
            .unwrap()
            .prefab = Some(template.clone());
        let json = serde_json::to_string(&game).unwrap();
        let restored: GameProject = serde_json::from_str(&json).unwrap();
        let resolved = restored.resolve_scene("arena").unwrap();
        assert_eq!(
            resolved
                .iter()
                .find(|e| e.object.id == 10)
                .unwrap()
                .components["health"]["maximum"],
            100.
        );
        assert_eq!(
            resolved
                .iter()
                .find(|e| e.object.id == 11)
                .unwrap()
                .components["health"]["maximum"],
            60.
        );
        restored
            .validate_with_registry(&module_engine_editor_composition::arpg::registry())
            .unwrap();
    }
    #[test]
    fn texture_attachment_and_unlink_preserve_individual_fields_and_inactive_data() {
        let prefab = Prefab {
            color: [255; 4],
            components: BTreeMap::from([
                (
                    "material".into(),
                    json!({"base_color":[1.,1.,1.,1.],"base_color_texture":"assets/base.png"}),
                ),
                ("network".into(), json!({"replication":true})),
            ]),
        };
        let mut object = AuthoredObject::new(WorldObject {
            id: 1,
            parent: None,
            transform: Transform::default(),
            color: [255; 4],
        });
        object.prefab = Some("p".into());
        object
            .overrides
            .insert("material.base_color".into(), json!([0.2, 0.3, 0.4, 1.]));
        attach_asset(&mut object, Some(&prefab), "assets/new.png").unwrap();
        assert_eq!(
            component_value(&object, Some(&prefab), "material")["base_color"],
            json!([0.2, 0.3, 0.4, 1.])
        );
        assert_eq!(object.overrides["material.base_color.0"], json!(0.2));
        assert_eq!(object.overrides["material.base_color.1"], json!(0.3));
        assert_eq!(object.overrides["material.base_color.2"], json!(0.4));
        assert_eq!(
            object.overrides["material.base_color_texture"],
            "assets/new.png"
        );
        let resolved = GameEntity {
            object: object.object.clone(),
            components: BTreeMap::from([
                (
                    "material".into(),
                    component_value(&object, Some(&prefab), "material"),
                ),
                ("network".into(), json!({"replication":true})),
            ]),
            references: BTreeMap::new(),
        };
        object.prefab = None;
        link_template(&mut object, &resolved, &BTreeMap::new());
        assert_eq!(object.components, resolved.components);
        assert!(object.overrides.is_empty());
        let composition = crate::host::composition_at(Path::new(".")).unwrap();
        let mut document = demo_document(WorldKind::Objects);
        document.game = Some(GameProject::demo());
        let visible = composition.activity(&document).unwrap().components;
        assert!(visible.contains("material"));
        assert!(!visible.contains("network"));
        assert_eq!(object.components["network"]["replication"], true);
    }
    #[test]
    fn disconnected_graph_can_be_repaired_and_wrong_pin_or_execution_order_is_rejected() {
        let registry = crate::host::composition_at(Path::new(".")).unwrap().systems;
        let mut graph = ExecutionGraph::gameplay();
        graph.stages[0].nodes[0].bindings.remove("input");
        assert!(registry.validate(&graph).is_err());
        let before = graph.clone();
        assert!(
            connect_pins(
                &mut graph,
                &registry,
                "external-resource::world",
                "world",
                "system-0",
                "input"
            )
            .is_err()
        );
        assert_eq!(graph, before);
        connect_pins(
            &mut graph,
            &registry,
            "external-resource::input",
            "input",
            "system-0",
            "input",
        )
        .unwrap();
        registry.validate(&graph).unwrap();
        assert!(
            connect_pins(
                &mut graph, &registry, "system-1", "world", "system-0", "world"
            )
            .is_err()
        );
        move_item(&mut graph.stages, 2, true);
        assert!(registry.validate(&graph).is_err());
        linear_after(&mut graph);
        assert!(
            registry.validate(&graph).is_err(),
            "Positions still cannot be read before movement produces them"
        );
    }
    #[test]
    fn removing_disconnected_ecs_does_not_replace_playing_object_host() {
        module_engine_script::requires_offline_sdk!();
        crate::requires_editor_vulkan!();
        let root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../..")
            .canonicalize()
            .unwrap();
        let mut document = module_engine_core::demo_document(WorldKind::Objects);
        document.game = Some(GameProject::empty());
        document.root.nodes.push(make_node(
            "archived-ecs",
            "world.ecs",
            "Archived ECS",
            [0., 0.],
            json!({}),
        ));
        crate::engine_profiles::finish_template(
            &mut document,
            crate::engine_profiles::ProfileKind::Neutral,
            &root,
        )
        .unwrap();
        let host = GameHost::build(
            document.clone(),
            crate::host::composition_at(&root).unwrap(),
            module_engine_host::HostOptions {
                asset_root: root.clone(),
                backend_root: Some(root.clone()),
                compile_root: None,
                render: module_engine_host::RenderMode::Graph,
                services: module_engine_host_services::HostServiceRegistry::new(),
                script_runtimes: module_engine_player::script_runtime_registry().unwrap(),
                services_enabled: false,
            },
            None,
        )
        .unwrap();
        let mut workbench = GameWorkbench::default();
        assert!(workbench.host.replace(host).is_none());
        workbench.game_document = Some(document.clone());
        workbench.set_engine_context(None, &root);
        workbench.set_deferred_preparation(true);
        workbench.tick(1. / 60., true).unwrap();
        let before = workbench.host.as_ref().unwrap().session.state().clone();
        document.root.nodes.retain(|node| node.id != "archived-ecs");
        let kind = game_host::world_kind(&document).unwrap();
        assert_eq!(kind, WorldKind::Objects);
        workbench.ensure(&document, &root, None, kind).unwrap();
        workbench.sync_graphics(&document).unwrap();
        assert!(workbench.game_preparation.is_none());
        let host = workbench.host.as_ref().unwrap();
        assert_eq!(host.session.world_kind(), WorldKind::Objects);
        assert_eq!(host.session.state(), &before);
        assert_eq!(host.accepted_document(), &document);
    }
    #[test]
    fn owned_custom_failure_and_cancel_keep_last_good_instance_running() {
        module_engine_script::requires_offline_sdk!();
        crate::requires_editor_vulkan!();
        let root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../..")
            .canonicalize()
            .unwrap();
        let artifacts = module_engine_script::TestArtifactGuard::new(
            &root.join(".work/test-temp"),
            "game-ui-owned-compile",
        )
        .unwrap();
        let id = "game-controller";
        let source = "// module-engine-state: {\"schema\":\"owned.ui/1\",\"initial\":{\"ticks\":0}}\nfn update(ctx: &mut ScriptContext) { ctx.state[\"ticks\"] = serde_json::json!(ctx.state[\"ticks\"].as_u64().unwrap() + 1); }";
        let mut document = native_test_document();
        document.custom_sources.insert(id.into(), source.into());
        let composition = crate::host::composition_at(&root).unwrap();
        let world_node = composition
            .modules
            .render_route(&document)
            .unwrap()
            .world
            .id
            .clone();
        let host = GameHost::build(
            document,
            composition,
            module_engine_host::HostOptions {
                asset_root: root.clone(),
                backend_root: None,
                compile_root: Some(root.clone()),
                render: module_engine_host::RenderMode::Headless { world_node },
                services: module_engine_host_services::HostServiceRegistry::new(),
                script_runtimes: module_engine_player::script_runtime_registry().unwrap(),
                services_enabled: false,
            },
            None,
        )
        .unwrap();
        let mut workbench = GameWorkbench::default();
        assert!(workbench.host.replace(host).is_none());
        workbench.tick(1. / 60., true).unwrap();
        let original = workbench.host.as_ref().unwrap().slots[id].clone();
        let before = original.lock().unwrap().state().unwrap();
        workbench.request_custom(
            id,
            "// module-engine-state: not json\nfn update(ctx: &mut ScriptContext) {}",
            &root,
        );
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        while workbench.pending.is_some() {
            workbench.tick(0., false).unwrap();
            assert!(std::time::Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(1));
        }
        assert!(workbench.custom_errors.contains_key(id));
        assert_eq!(original.lock().unwrap().source(), source);
        assert_eq!(original.lock().unwrap().state().unwrap(), before);

        let compiler = ScriptCompiler::new(root, artifacts.path().join("compile"));
        let source = source.to_owned();
        let (entered, started) = mpsc::channel();
        let (release, released) = mpsc::channel();
        let (observed, result) = mpsc::channel();
        let (receiver, lease) = module_engine_script::spawn_job(move |cancelled| {
            entered.send(()).unwrap();
            released.recv().unwrap();
            let result = compiler
                .compile_kind_cancellable(&source, ScriptKind::Update, cancelled)
                .map_err(|error| error.to_string());
            observed.send(result.as_ref().unwrap_err().clone()).unwrap();
            result
        });
        workbench.pending = Some((id.into(), receiver));
        workbench.pending_job = Some(lease);
        started.recv_timeout(Duration::from_secs(10)).unwrap();
        // Cancellation is the same path used by Stop/Drop. The gated producer
        // proves it returns without joining while the installed version lives.
        workbench.cancel_pending_custom();
        assert!(workbench.pending.is_none());
        release.send(()).unwrap();
        assert!(
            result
                .recv_timeout(Duration::from_secs(10))
                .unwrap()
                .contains("cancelled")
        );
        assert_eq!(original.lock().unwrap().state().unwrap(), before);
        workbench.tick(1. / 60., true).unwrap();
        assert_eq!(
            original.lock().unwrap().state().unwrap()["ticks"],
            before["ticks"].as_u64().unwrap() + 1
        );
    }
    #[test]
    fn headless_graph_editor_keeps_incomplete_draft_out_of_saved_document() {
        let mut document = demo_document(WorldKind::Objects);
        document.game = Some(GameProject::demo());
        let saved = document.game.clone();
        let mut workbench = GameWorkbench::default();
        let mut draft = document.game.as_ref().unwrap().execution.clone();
        draft.stages[0].nodes[0].bindings.clear();
        workbench.graph_draft = Some(draft.clone());
        workbench.graph_base = Some(document.game.as_ref().unwrap().execution.clone());
        workbench
            .focus_system_node(
                &document,
                &draft.stages[0].name,
                &draft.stages[0].nodes[0].id,
                &draft.stages[0].nodes[0].module,
            )
            .unwrap();
        let context = egui::Context::default();
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let mut output = context.run_ui(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    Vec2::new(1400., 1000.),
                )),
                ..Default::default()
            },
            |ui| {
                assert!(!workbench.systems_ui(
                    ui,
                    &mut document,
                    &root,
                    &crate::host::registry().unwrap()
                ));
            },
        );
        assert!(!output.shapes.is_empty());
        output.textures_delta.clear();
        assert_eq!(document.game, saved);
        assert_eq!(workbench.graph_draft.as_ref(), Some(&draft));
        assert!(
            workbench.graph_draft.as_ref().unwrap().stages[0].nodes[0]
                .bindings
                .is_empty()
        );
    }
}
