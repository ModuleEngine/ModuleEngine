//! Native authoring UI. Models and validators remain independent of egui.

use crate::host::connected_renderer as registered_renderer;
use crate::{
    authoring::{PreviewBuilder, Scripts},
    canvas::{self, CanvasAction, CanvasEdge, CanvasNode, CanvasPort, CanvasState},
    host, project,
};
use eframe::egui::{self, Color32, RichText, Vec2};
use module_engine_core::{
    Camera, ControlCommand, Graph, GraphDocument, ModuleRegistry, ModuleRole, Runtime, ScriptMode,
    Severity, WorldKind, make_edge, make_node, node_ports, validate_graph,
};
use module_engine_custom::{
    CodeNodeKind, CommandNodeKind, CommandProgram, CustomProgram, demo_source,
};
use module_engine_project::{
    CheckpointStore, ConflictChoice, MergeResult, SnapshotHistory, diff_documents, merge_documents,
};
use module_engine_script::ScriptKind;
use module_engine_vulkan::PassRole;
#[cfg(test)]
use module_engine_vulkan::RenderPath;
use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
};

#[cfg(feature = "verification")]
#[path = "animation_verification.rs"]
pub(crate) mod animation_verification;
#[path = "area_drag.rs"]
mod area_drag;
#[path = "assets_workspace_ui.rs"]
mod assets_workspace_ui;
#[cfg(feature = "verification")]
#[path = "composition_capture.rs"]
mod composition_capture;
#[path = "composition_edit.rs"]
mod composition_edit;
#[path = "dock.rs"]
mod dock;
#[path = "editor_ui.rs"]
pub(crate) mod editor_ui;
#[path = "editor_workflow.rs"]
pub(crate) mod editor_workflow;
#[path = "engine_overview.rs"]
mod engine_overview;
#[cfg(feature = "verification")]
#[path = "merge_capture.rs"]
mod merge_capture;
#[path = "merge_workflow.rs"]
mod merge_workflow;
#[path = "native_windows.rs"]
mod native_windows;
#[path = "node_drafts.rs"]
mod node_drafts;
#[path = "panels.rs"]
mod panels;
#[path = "panes.rs"]
mod panes;
#[cfg(feature = "verification")]
#[path = "editor_benchmark.rs"]
pub(crate) mod performance;
#[path = "post_effect_packages.rs"]
pub(crate) mod post_effect_packages;
#[path = "properties.rs"]
pub(crate) mod properties;
#[path = "render_settings_ui.rs"]
mod render_settings_ui;
#[path = "scene_sources.rs"]
mod scene_sources;
#[path = "scene_workspace.rs"]
mod scene_workspace;
#[path = "ui_kit/mod.rs"]
pub(crate) mod ui_kit;
#[path = "window_navigation.rs"]
mod window_navigation;
#[path = "workspaces.rs"]
mod workspaces;
use dock::{DockLayout, EditorDescriptor, EditorType, WorkspaceKind};
use panes::PaneMemory;

#[derive(Clone, Copy, PartialEq)]
enum Tab {
    Graph,
    File,
    Custom,
    Shader,
    History,
}
#[derive(Clone, Copy, PartialEq, serde::Serialize, serde::Deserialize)]
enum CustomView {
    Text,
    Graph,
    Both,
}

struct SceneGesture {
    before: GraphDocument,
    scene: String,
    id: u64,
    transform: module_engine_core::Transform,
}

pub struct Editor {
    interactive_ui: bool,
    game_workbench: crate::game_ui::GameWorkbench,
    pub(super) assets: assets_workspace_ui::AssetsWorkbench,
    scene_gesture: Option<SceneGesture>,
    pub document: GraphDocument,
    registry: ModuleRegistry,
    overview: engine_overview::OverviewCache,
    composition_edit: composition_edit::CompositionEdit,
    overview_navigation: Option<engine_overview::OverviewTarget>,
    runtime: Option<Runtime>,
    diagnostics: Vec<module_engine_core::Diagnostic>,
    runtime_error: Option<String>,
    game_preparation_error: Option<(String, String)>,
    game_execution_error: Option<String>,
    status: String,
    dirty: bool,
    path: String,
    tab: Tab,
    custom_view: CustomView,
    graph_path: Vec<usize>,
    graph_canvas: CanvasState,
    code_canvas: CanvasState,
    current_source: String,
    program: Option<CustomProgram>,
    command_program: Option<CommandProgram>,
    source_error: Option<String>,
    state_migration: String,
    code_positions: BTreeMap<String, [f32; 2]>,
    json_draft: String,
    json_dirty: bool,
    json_revision: u64,
    #[cfg(test)]
    json_formats: usize,
    node_drafts: node_drafts::NodeDrafts,
    playing: bool,
    time: f64,
    camera: Camera,
    texture: Option<egui::TextureHandle>,
    gpu_texture: module_engine_player::gpu_presentation::GpuTexture,
    gpu_bridge:
        Option<std::sync::Arc<module_engine_player::gpu_presentation::GpuPresentationBridge>>,
    last_render: f64,
    last_tick: f64,
    stats: String,
    scripts: Scripts,
    preview_builder: PreviewBuilder,
    rust_edits: BTreeMap<String, f64>,
    current_shader: String,
    history: SnapshotHistory,
    history_dirty: bool,
    history_edit_time: f64,
    checkpoint_label: String,
    merge_base: String,
    merge_theirs: String,
    merge_result: Option<merge_workflow::PreparedMerge>,
    #[cfg(feature = "verification")]
    merge_capture: merge_capture::MergeCapture,
    #[cfg(feature = "verification")]
    composition_capture: composition_capture::CompositionCapture,
    diff_text: String,
    distribution: Option<crate::distribution::Distribution>,
    policy_baseline: GraphDocument,
    source_files: Result<module_engine_project::ProjectFileState, String>,
    scene_source_ui: scene_sources::SceneSourceUi,
    workspace: WorkspaceKind,
    workspaces: workspaces::Workspaces,
    engine_layout: DockLayout,
    project_layout: DockLayout,
    engine_panes: BTreeMap<u64, PaneMemory>,
    project_panes: BTreeMap<u64, PaneMemory>,
    panel_registry: Vec<panes::ModulePanelRegistration>,
    module_document_instance: u64,
    document_revision: u64,
    module_tool_states: BTreeMap<String, panes::ModuleToolState>,
    active_object: Option<u64>,
    authored_object_ids: std::collections::BTreeSet<u64>,
    diagnostic_personal_root: Option<PathBuf>,
    #[cfg(test)]
    test_personal_settings: module_engine_script::TestArtifactGuard,
    personal_dirty: bool,
    personal_save_time: f64,
    last_ui_frame: Option<u64>,
    authoring_intent: bool,
    workflow: editor_workflow::Workflow,
    #[cfg(feature = "verification")]
    ui_capture: crate::ui_capture::Capture,
    pending_area_focus: Option<u64>,
    area_drag: Option<area_drag::AreaDrag>,
    area_drop_targets: Vec<(u64, egui::Rect)>,
    area_host_windows: BTreeMap<Option<(String, u64)>, usize>,
    pending_area_geometry: BTreeSet<(String, u64)>,
    area_geometry: BTreeMap<(String, u64), native_windows::AreaGeometryTracker>,
    engine_navigation: window_navigation::WindowNavigation,
    project_navigation: window_navigation::WindowNavigation,
    // The palette is a separate pane: its own graph_path must never become
    // the destination of an insertion intended for the last focused graph.
    engine_library_graph: Option<u64>,
    project_library_graph: Option<u64>,
    module_search: String,
}

impl Editor {
    fn poll_gpu_presentation(&mut self) {
        if let Some(runtime) = &self.runtime
            && let Err(error) = runtime.poll_presentation()
        {
            self.runtime_error = Some(error.into());
        }
        if let Err(error) = self.game_workbench.poll_gpu_presentation() {
            self.status = error;
        }
    }
    #[allow(dead_code)] // Compatibility for embeddings; native windows pass the bridge before the initial rebuild.
    pub(crate) fn set_gpu_presentation(
        &mut self,
        bridge: Option<
            std::sync::Arc<module_engine_player::gpu_presentation::GpuPresentationBridge>,
        >,
    ) {
        self.preview_builder
            .set_presentation_target(bridge.as_ref().map(|bridge| bridge.target()));
        self.game_workbench.set_gpu_presentation(bridge.clone());
        self.gpu_bridge = bridge;
        self.rebuild();
    }
    /// Bind legacy PropertySchema dependency scans to the accepted live world.
    /// A pending world replacement cannot borrow the previous provider's IDs.
    pub(super) fn asset_property_object_ids(&self) -> Option<std::collections::BTreeSet<u64>> {
        self.asset_property_object_ids_for(&self.document)
    }

    fn asset_property_object_ids_for(
        &self,
        document: &GraphDocument,
    ) -> Option<std::collections::BTreeSet<u64>> {
        let runtime = self.runtime.as_ref()?;
        if !runtime.world_source_matches(document) {
            return None;
        }
        Some(
            runtime
                .objects()
                .map(|objects| objects.into_iter().map(|object| object.id).collect())
                .unwrap_or_else(|_| {
                    runtime
                        .snapshot()
                        .items
                        .into_iter()
                        .map(|item| item.id)
                        .collect()
                }),
        )
    }

    pub fn show_custom(&mut self) {
        self.reveal_editor(EditorType::RustCustom);
        self.tab = Tab::Custom;
        self.custom_view = CustomView::Both;
        self.code_canvas.zoom = 0.55;
        if let Some(source) = self
            .document
            .root
            .nodes
            .iter()
            .find(|n| self.registry.script_mode(&n.module) == Some(ScriptMode::Update))
            .and_then(|n| n.params.get("source_id"))
            .and_then(serde_json::Value::as_str)
        {
            self.current_source = source.into();
            self.parse_custom();
            self.restore_code_positions();
        }
        self.seed_capture_pane();
    }
    #[cfg(feature = "verification")]
    pub fn show_verification_view(&mut self, view: &str) -> Result<(), String> {
        if let Some(label) = view.strip_prefix("pane:") {
            if self.can_author_engine() {
                self.workspace = WorkspaceKind::Engine;
            }
            let kind = self
                .available_editors()
                .into_iter()
                .find(|descriptor| descriptor.label == label)
                .ok_or_else(|| format!("Unavailable verification pane: {label}"))?
                .editor;
            self.open_window(kind.clone());
            let active = self.active_window();
            let layout = match self.workspace {
                WorkspaceKind::Engine => &self.engine_layout,
                WorkspaceKind::Project => &self.project_layout,
            };
            if !layout
                .panes()
                .into_iter()
                .any(|(id, editor)| Some(id) == active && editor == kind)
            {
                return Err(format!("Requested pane did not open: {label}"));
            }
            eprintln!("Verification active pane: {label}");
            return Ok(());
        }
        match view {
            "detached-scene" => {
                self.workspace = WorkspaceKind::Project;
                self.reveal_editor(EditorType::Scene);
                self.camera = crate::scene_view_ui::SceneViewportState::default().camera;
                if let Some(id) = self.active_window()
                    && let Err(error) = self.project_layout.detach(id)
                {
                    self.status = error;
                }
            }
            "detached" => {
                self.reveal_editor(EditorType::EngineOverview);
                if let Err(error) = self.engine_layout.detach(1) {
                    self.status = error;
                }
            }
            "overview" => self.reveal_editor(EditorType::EngineOverview),
            "render" => self.reveal_editor(EditorType::ModuleGraph),
            "shader" => self.reveal_editor(EditorType::Hlsl),
            "history" => self.reveal_editor(EditorType::History),
            "engine" => {
                self.workspace = WorkspaceKind::Engine;
                self.graph_canvas.zoom = 0.5;
            }
            "settings" => self.reveal_editor(EditorType::ProjectSettings),
            "game" | "game-timings" => {
                self.workspace = WorkspaceKind::Project;
                self.reveal_editor(EditorType::Game);
                if view == "game-timings" && self.ui_capture.wait_for_game_timings() {
                    self.game_workbench.set_frame_profiling(true);
                    self.playing = true;
                }
            }
            "scene" => {
                self.workspace = WorkspaceKind::Project;
                self.reveal_editor(EditorType::Scene);
                self.camera = crate::scene_view_ui::SceneViewportState::default().camera;
                if let Some(game) = &self.document.game {
                    self.game_workbench.normalize_selection(game);
                    let selected = game
                        .resolve_scene(&self.game_workbench.scene)
                        .ok()
                        .and_then(|objects| {
                            objects
                                .into_iter()
                                .find(|entity| entity.components.contains_key("player"))
                        })
                        .map(|entity| entity.object.id);
                    self.game_workbench.select(selected);
                }
            }
            "hierarchy" => {
                self.workspace = WorkspaceKind::Project;
                self.reveal_editor(EditorType::Hierarchy);
            }
            "scene-files" => {
                self.workspace = WorkspaceKind::Project;
                self.reveal_editor(EditorType::Assets);
                if let Some(pane) = self.active_window()
                    && let Some(binding) = self
                        .document
                        .game
                        .as_ref()
                        .and_then(|g| g.scene_assets.values().next())
                {
                    self.assets.reveal_source(
                        (self.workspace_key(), pane),
                        &binding.id,
                        &binding.path,
                    );
                }
            }
            "assets" => {
                self.workspace = WorkspaceKind::Project;
                self.reveal_editor(EditorType::Assets);
            }
            "systems" => self.reveal_editor(EditorType::GameSystems),
            _ => {}
        }
        match view {
            "render" => {
                if let Some(renderer) = registered_pass_renderer(&self.document, &self.registry)
                    && let Some(index) = self
                        .document
                        .root
                        .nodes
                        .iter()
                        .position(|node| node.id == renderer.id)
                {
                    self.graph_path = vec![index];
                    self.graph_canvas.zoom = 0.48;
                }
            }
            "shader" => {
                self.tab = Tab::Shader;
                self.current_shader = self
                    .document
                    .shader_sources
                    .keys()
                    .next()
                    .cloned()
                    .unwrap_or_default();
            }
            "history" => self.tab = Tab::History,
            "custom" => self.show_custom(),
            _ => {}
        }
        self.seed_capture_pane();
        Ok(())
    }
    #[cfg(test)]
    pub fn new(document: GraphDocument, path: PathBuf) -> Self {
        let distribution = crate::distribution::detect(
            &path,
            &document,
            Some(crate::distribution::DistributionProfile::Full),
        )
        .expect(
            "Tests require a verified Full source inventory; Team markers must never be bypassed",
        );
        assert!(
            distribution.can_author_engine(),
            "Verified Full fixture unavailable: {:?}",
            distribution.source_status
        );
        let mut editor = Self::new_with_policy(document, path, Some(distribution));
        editor.workspace = WorkspaceKind::Engine;
        editor
    }
    #[cfg(test)]
    pub fn new_with_distribution(
        document: GraphDocument,
        path: PathBuf,
        distribution: crate::distribution::Distribution,
    ) -> Self {
        Self::new_with_policy(document, path, Some(distribution))
    }
    #[cfg(any(test, feature = "verification"))]
    /// Isolate only personal UI state for an explicitly requested diagnostic run.
    /// The distribution and its source/SDK permissions remain unchanged.
    pub(crate) fn new_with_diagnostic_personal_root(
        document: GraphDocument,
        path: PathBuf,
        distribution: crate::distribution::Distribution,
        personal_root: Option<PathBuf>,
    ) -> Self {
        Self::new_with_policy_and_personal_root(document, path, Some(distribution), personal_root)
    }
    /// Bind the native presentation endpoint before launching any renderer
    /// preparation. Shader/device work stays in the existing background jobs.
    pub(crate) fn new_native_with_diagnostic_personal_root(
        document: GraphDocument,
        path: PathBuf,
        distribution: crate::distribution::Distribution,
        personal_root: Option<PathBuf>,
        bridge: Option<
            std::sync::Arc<module_engine_player::gpu_presentation::GpuPresentationBridge>,
        >,
    ) -> Self {
        Self::new_with_policy_and_personal_root_and_presentation(
            document,
            path,
            Some(distribution),
            personal_root,
            bridge,
        )
    }
    #[cfg(test)]
    fn new_with_policy(
        document: GraphDocument,
        path: PathBuf,
        distribution: Option<crate::distribution::Distribution>,
    ) -> Self {
        Self::new_with_policy_and_personal_root(document, path, distribution, None)
    }
    #[cfg(any(test, feature = "verification"))]
    fn new_with_policy_and_personal_root(
        document: GraphDocument,
        path: PathBuf,
        distribution: Option<crate::distribution::Distribution>,
        diagnostic_personal_root: Option<PathBuf>,
    ) -> Self {
        Self::new_with_policy_and_personal_root_and_presentation(
            document,
            path,
            distribution,
            diagnostic_personal_root,
            None,
        )
    }
    fn new_with_policy_and_personal_root_and_presentation(
        document: GraphDocument,
        path: PathBuf,
        distribution: Option<crate::distribution::Distribution>,
        diagnostic_personal_root: Option<PathBuf>,
        bridge: Option<
            std::sync::Arc<module_engine_player::gpu_presentation::GpuPresentationBridge>,
        >,
    ) -> Self {
        #[cfg(all(test, target_os = "linux"))]
        crate::register_isolated_editor_teardown();
        let mut canvas = CanvasState::new("engine-graph");
        canvas.zoom = 0.82;
        let (registry, initial_status) = match distribution
            .as_ref()
            .map(|p| host::registry_at(&p.package_root))
            .unwrap_or_else(host::registry)
        {
            Ok(registry) => (registry, "Ready. Edit the graph or open Custom.".into()),
            Err(error) => (
                ModuleRegistry::builtin(),
                format!("Module registration error: {error}"),
            ),
        };
        let history = SnapshotHistory::new(document.clone(), 200);
        let policy_baseline = document.clone();
        let scripts = match &distribution {
            Some(profile) => match profile.compile_root() {
                Ok(root) => Scripts::with_root(root),
                Err(error) => Scripts::disabled(error),
            },
            None => Scripts::disabled("Distribution/source manifest unavailable".into()),
        };
        let source_files = module_engine_project::ProjectFileState::observe(&path, &document);
        let mut editor = Self {
            overview: Default::default(),
            composition_edit: Default::default(),
            overview_navigation: None,
            interactive_ui: false,
            game_workbench: {
                let mut workbench = crate::game_ui::GameWorkbench::with_modules(registry.clone());
                workbench.set_gpu_presentation(bridge.clone());
                workbench
            },
            assets: assets_workspace_ui::AssetsWorkbench::default(),
            scene_gesture: None,
            json_draft: serde_json::to_string_pretty(&document).unwrap_or_default(),
            workflow: editor_workflow::Workflow::new(document.clone()),
            document,
            registry,
            runtime: None,
            diagnostics: vec![],
            runtime_error: None,
            game_preparation_error: None,
            game_execution_error: None,
            status: initial_status,
            dirty: false,
            path: path.to_string_lossy().into(),
            tab: Tab::Graph,
            custom_view: CustomView::Both,
            graph_path: vec![],
            graph_canvas: canvas,
            code_canvas: CanvasState::new("rust-graph"),
            current_source: "speed".into(),
            program: None,
            command_program: None,
            source_error: None,
            state_migration: "{}".into(),
            code_positions: BTreeMap::new(),
            json_dirty: false,
            json_revision: 0,
            #[cfg(test)]
            json_formats: 0,
            node_drafts: Default::default(),
            playing: true,
            time: 0.,
            camera: Camera::default(),
            texture: None,
            gpu_texture: Default::default(),
            gpu_bridge: bridge.clone(),
            last_render: -1.,
            last_tick: 0.,
            stats: String::new(),
            scripts,
            preview_builder: {
                let mut builder = PreviewBuilder::new();
                builder.set_presentation_target(bridge.as_ref().map(|bridge| bridge.target()));
                builder
            },
            rust_edits: BTreeMap::new(),
            current_shader: String::new(),
            history,
            history_dirty: false,
            history_edit_time: 0.,
            checkpoint_label: "Project version".into(),
            merge_base: "project-base.json".into(),
            merge_theirs: "project-theirs.json".into(),
            merge_result: None,
            #[cfg(feature = "verification")]
            merge_capture: Default::default(),
            #[cfg(feature = "verification")]
            composition_capture: Default::default(),
            diff_text: String::new(),
            distribution,
            policy_baseline,
            source_files,
            scene_source_ui: Default::default(),
            workspace: WorkspaceKind::Project,
            workspaces: Default::default(),
            engine_layout: DockLayout::default_for(WorkspaceKind::Engine),
            project_layout: DockLayout::default_for(WorkspaceKind::Project),
            engine_panes: BTreeMap::new(),
            project_panes: BTreeMap::new(),
            panel_registry: vec![],
            module_document_instance: panes::next_tool_identity(),
            document_revision: 0,
            module_tool_states: BTreeMap::new(),
            active_object: Some(1),
            authored_object_ids: std::collections::BTreeSet::new(),
            diagnostic_personal_root,
            #[cfg(test)]
            test_personal_settings: module_engine_script::TestArtifactGuard::new(
                &std::env::temp_dir().join("module-engine-editor-settings"),
                "editor-personal-settings",
            )
            .expect("A test Editor requires an isolated personal settings directory"),
            personal_dirty: false,
            personal_save_time: 0.0,
            last_ui_frame: None,
            authoring_intent: false,
            #[cfg(feature = "verification")]
            ui_capture: crate::ui_capture::Capture::new(),
            pending_area_focus: None,
            area_drag: None,
            area_drop_targets: vec![],
            area_host_windows: BTreeMap::new(),
            pending_area_geometry: BTreeSet::new(),
            area_geometry: BTreeMap::new(),
            engine_navigation: window_navigation::WindowNavigation::default(),
            project_navigation: window_navigation::WindowNavigation::default(),
            engine_library_graph: None,
            project_library_graph: None,
            module_search: String::new(),
        };
        #[cfg(feature = "verification")]
        editor.v050_observe_startup("constructor-before-rebuild");
        if cfg!(feature = "verification")
            && std::env::var_os("EFRAME_SCREENSHOT_TO").is_some()
            && editor.gpu_bridge.is_none()
        {
            // eframe's test-only capture exits after two frames. Prepare the real
            // Vulkan route before those frames so the capture verifies its UI.
            editor.diagnostics = validate_graph(&editor.document, &editor.registry);
            match Runtime::from_document(&editor.document, &editor.registry) {
                Ok(runtime) => {
                    editor.authored_object_ids = runtime
                        .objects()
                        .unwrap_or_default()
                        .into_iter()
                        .map(|o| o.id)
                        .collect();
                    editor.runtime = Some(runtime);
                }
                Err(error) => editor.runtime_error = Some(error.to_string()),
            }
            editor.playing = false;
        } else {
            editor.rebuild();
        }
        let _ = editor.register_module_panel(
            "module.100",
            "scene.extract",
            "Participating Modules",
            false,
            panes::participating_modules_panel,
        );
        if let Err(error) =
            editor.install_authoring_tools(module_engine_editor_composition::authoring())
        {
            editor.status = error;
        }
        let _ = editor.describe_module_panel("module.100", module_engine_core::CapabilityMetadata::new(
            "Participating Modules", "Inspect the actual participating module contracts; this panel does not activate them.",
            module_engine_core::CapabilityOwner::Engine, module_engine_core::CapabilityKind::EditorTool, env!("CARGO_PKG_NAME"),
        ).configured_by([module_engine_core::CapabilityConfiguration::ModuleTool]));
        #[cfg(feature = "verification")]
        editor.v050_observe_startup("after-authoring-tools");
        editor.load_personal_layouts();
        if let Err(error) = editor.scripts.set_asset_root(&editor.project_asset_root()) {
            editor.status = error;
        }
        #[cfg(feature = "verification")]
        editor.v050_observe_startup("after-personal-layouts");
        editor.parse_custom();
        #[cfg(feature = "verification")]
        editor.v050_observe_startup("after-parse-custom");
        editor.restore_code_positions();
        editor.compile_connected_scripts();
        if editor.document.game.is_some() {
            editor.playing = false;
        }
        #[cfg(feature = "verification")]
        editor.v050_observe_startup("before-initialize-workflow");
        editor.initialize_workflow();
        #[cfg(feature = "verification")]
        editor.v050_observe_startup("constructor-complete");
        editor
    }

    fn is_update_source(&self) -> bool {
        self.is_update_id(&self.current_source)
    }

    fn is_game_source(&self, id: &str) -> bool {
        self.document.game.as_ref().is_some_and(|game| {
            crate::game_host::script_ids(game, &self.registry)
                .iter()
                .any(|source| source == id)
        })
    }

    fn is_update_id(&self, id: &str) -> bool {
        if self.document.game.as_ref().is_some_and(|g| {
            crate::game_host::script_ids(g, &self.registry)
                .iter()
                .any(|s| s == id)
        }) {
            return true;
        }
        self.document.root.nodes.iter().any(|node| {
            self.registry.script_mode(&node.module) == Some(ScriptMode::Update)
                && node
                    .params
                    .get("source_id")
                    .and_then(serde_json::Value::as_str)
                    == Some(id)
        })
    }

    fn compile_connected_scripts(&mut self) {
        let ids = self
            .document
            .root
            .nodes
            .iter()
            .filter_map(|node| {
                let kind = match self.registry.script_mode(&node.module)? {
                    ScriptMode::Update => ScriptKind::Update,
                    ScriptMode::Scalar => ScriptKind::Speed,
                };
                let id = node
                    .params
                    .get("source_id")
                    .and_then(serde_json::Value::as_str)?;
                Some((id.to_owned(), kind))
            })
            .collect::<Vec<_>>();
        for (id, kind) in ids {
            if let Some(source) = self.document.custom_sources.get(&id)
                && (kind == ScriptKind::Update || self.scripts.has_active(&id))
                && (self.scripts.active_source(&id) != Some(source.as_str())
                    || !self.scripts.has_active_kind(&id, kind))
            {
                self.scripts.request(&id, source, kind);
            }
        }
    }

    fn set_custom_permission(
        &mut self,
        choice: crate::team_custom_consent::Choice,
    ) -> Result<(), String> {
        use crate::team_custom_consent::Choice;
        let distribution = self
            .distribution
            .as_mut()
            .ok_or("No Team project is open")?;
        distribution.record_custom_consent(choice)?;
        if choice == Choice::Deny {
            self.status = "Custom Rust compilation is disabled for this Team project".into();
            return Ok(());
        }
        let root = distribution.compile_root()?;
        self.scripts = Scripts::with_root(root);
        self.scripts.set_asset_root(&self.project_asset_root())?;
        self.compile_connected_scripts();
        self.status = "Custom Rust compilation is allowed for this Team project".into();
        Ok(())
    }

    fn finish_released_graph_drag(&mut self, primary_down: bool) {
        if primary_down {
            return;
        }
        let mut released = self.graph_canvas.node_drag_active;
        self.graph_canvas.node_drag_active = false;
        for pane in self
            .engine_panes
            .values_mut()
            .chain(self.project_panes.values_mut())
        {
            released |= pane.graph_canvas.node_drag_active;
            pane.graph_canvas.node_drag_active = false;
        }
        if released {
            self.flush_history();
        }
    }

    fn flush_history(&mut self) {
        if self.scene_gesture.is_some() {
            return;
        }
        if self.history_dirty {
            self.history.record("Project change", &self.document);
            self.prune_asset_history();
            self.history_dirty = false;
        }
    }

    fn validate_document_restore(&self, document: &GraphDocument) -> Result<(), String> {
        if self.json_dirty || self.game_workbench.has_graph_draft() {
            return Err(
                "Apply or discard the JSON and Gameplay Systems drafts before restoring a version"
                    .into(),
            );
        }
        self.validate_candidate(document, self.can_author_engine())?;
        self.validate_asset_restore(document)
    }

    fn restore_saved_version(&mut self, document: &GraphDocument) -> Result<(), String> {
        if let Some(blocker) = self.checkpoint_restore_blocker() {
            return Err(blocker);
        }
        self.validate_document_restore(document)?;
        self.record_validated_restore("Restore version", document.clone());
        Ok(())
    }

    fn record_validated_restore(&mut self, label: &str, document: GraphDocument) {
        self.cancel_active_scene_gestures();
        self.flush_history();
        self.history.record(label, &document);
        self.prune_asset_history();
        self.apply_restored_document(document);
    }

    // All fallible admission checks precede a history cursor change.
    fn apply_restored_document(&mut self, document: GraphDocument) {
        self.overview.invalidate(self.last_tick);
        self.game_workbench.stop();
        self.game_workbench.invalidate_preview_assets();
        if document.asset_manifest != self.document.asset_manifest {
            self.assets.invalidate();
        } else {
            self.assets.invalidate_usages();
        }
        if document.game.is_some() {
            self.playing = false;
        }
        self.document = document;
        self.advance_document_revision();
        if self.can_author_engine() {
            self.policy_baseline = self.document.clone();
        }
        self.graph_path.clear();
        self.graph_canvas.selected = None;
        self.graph_canvas.pending = None;
        self.code_canvas.selected = None;
        self.code_canvas.pending = None;
        self.program = None;
        self.command_program = None;
        self.json_dirty = false;
        self.json_draft = serde_json::to_string_pretty(&self.document).unwrap_or_default();
        if !self
            .document
            .custom_sources
            .contains_key(&self.current_source)
        {
            self.current_source = self
                .document
                .custom_sources
                .keys()
                .next()
                .cloned()
                .unwrap_or_default();
        }
        self.parse_custom();
        self.restore_code_positions();
        self.rebuild();
        self.compile_connected_scripts();
        self.dirty = true;
    }

    fn undo(&mut self) {
        if !self.resolve_node_drafts_before("Undo") {
            return;
        }
        self.cancel_active_scene_gestures();
        if self.game_workbench.has_graph_draft() {
            self.status = "Apply or discard the Gameplay Systems draft before Undo".into();
            return;
        }
        if self.json_dirty {
            self.status = "Apply or discard the JSON draft before Undo".into();
            return;
        }
        self.flush_history();
        if !self.history.can_undo() {
            return;
        }
        if self.asset_history_replay(false) {
            return;
        }
        if let Some(entry) = self
            .history
            .cursor()
            .checked_sub(1)
            .and_then(|cursor| self.history.entries().get(cursor))
            && let Err(error) = self.validate_document_restore(&entry.document)
        {
            self.status = error;
            return;
        }
        if let Some(document) = self.history.undo() {
            self.apply_restored_document(document);
            self.status = "Change undone".into();
        }
    }

    fn redo(&mut self) {
        if !self.resolve_node_drafts_before("Redo") {
            return;
        }
        self.cancel_active_scene_gestures();
        if self.game_workbench.has_graph_draft() {
            self.status = "Apply or discard the Gameplay Systems draft before Redo".into();
            return;
        }
        if self.json_dirty {
            self.status = "Apply or discard the JSON draft before Redo".into();
            return;
        }
        self.flush_history();
        if self.asset_history_replay(true) {
            return;
        }
        if let Some(entry) = self.history.entries().get(self.history.cursor() + 1)
            && let Err(error) = self.validate_document_restore(&entry.document)
        {
            self.status = error;
            return;
        }
        if let Some(document) = self.history.redo() {
            self.apply_restored_document(document);
            self.status = "Change redone".into();
        }
    }

    fn switch_gpu_path(&mut self, module: &str, path: &str) {
        if !self.resolve_node_drafts_before("replacing modules") {
            return;
        }
        if !self.can_author_engine() {
            self.status = "Engine authoring unavailable in this profile/source package".into();
            return;
        }
        if self.json_dirty {
            return;
        }
        let Some((descriptor, preset)) =
            self.registry
                .descriptor(module)
                .zip(self.registry.renderer_adapter(module).and_then(|adapter| {
                    adapter
                        .graph_presets()
                        .iter()
                        .find(|preset| preset.id == path)
                }))
        else {
            self.status = "The selected Engine does not provide this render path.".into();
            return;
        };
        let label = descriptor.label.clone();
        self.flush_history();
        let (old_passes, old_resources) = document_render_targets(&self.document, &self.registry);
        let active =
            registered_renderer(&self.document, &self.registry).map(|node| node.id.clone());
        if let Some(node) = self
            .document
            .root
            .nodes
            .iter_mut()
            .find(|node| active.as_ref() == Some(&node.id))
        {
            node.module = module.into();
            node.label = label;
            node.params = serde_json::json!({});
            node.subgraph = Some(Box::new((preset.build)()));
            let (passes, resources) = document_render_targets(&self.document, &self.registry);
            module_engine_core::cleanup_removed_render_settings(
                &mut self.document,
                &old_passes.difference(&passes).cloned().collect(),
                &old_resources.difference(&resources).cloned().collect(),
            );
            for id in passes.difference(&old_passes) {
                properties::expose_new_gpu_pass(&mut self.document, &self.registry, id);
            }
            self.graph_path.clear();
            self.graph_canvas.home();
            self.graph_canvas.zoom = 0.82;
            self.policy_baseline = self.document.clone();
            self.changed(true);
            self.flush_history();
        }
    }

    fn poll_candidates(&mut self) {
        self.scripts.poll(&self.document, &self.registry);
        if let Err(error) = self.poll_graph_apply() {
            self.reject_graph_apply(error);
        }
        if let Err(error) = self.game_workbench.poll_preparation(&self.document) {
            self.game_preparation_error = Some((error.clone(), error.clone()));
            self.runtime_error = Some(error);
        } else if let Some((cause, displayed)) = &self.game_preparation_error
            && self.runtime_error.as_ref() == Some(displayed)
            && !self.game_workbench.has_pending_preparation()
            && !self
                .game_workbench
                .activity_snapshots()
                .iter()
                .any(|activity| activity.error.as_ref() == Some(cause))
        {
            self.runtime_error = None;
            self.game_preparation_error = None;
        }
        let backend_root = self
            .distribution
            .as_ref()
            .map(|distribution| distribution.package_root.clone())
            .unwrap_or_else(project::source_root);
        if let Some(mut runtime) =
            self.preview_builder
                .poll_at(&self.document, &self.registry, &backend_root)
        {
            if let Err(error) = runtime.apply_project_settings(self.time) {
                self.preview_builder.failed_apply(&error.to_string());
                self.runtime_error = Some(error.into());
                return;
            }
            let authored = runtime
                .objects()
                .unwrap_or_default()
                .into_iter()
                .map(|o| o.id)
                .collect();
            let kept = self
                .runtime
                .as_mut()
                .is_some_and(|previous| runtime.adopt_world(previous));
            if !kept {
                self.authored_object_ids = authored;
                self.time = 0.;
            }
            if let Err(error) = runtime.apply_project_settings(self.time) {
                if kept && let Some(previous) = &mut self.runtime {
                    previous.adopt_world(&mut runtime);
                }
                self.preview_builder.failed_apply(&error.to_string());
                self.runtime_error = Some(error.into());
                self.playing = false;
                return;
            }
            self.runtime = Some(runtime);
            self.preview_builder.applied();
            self.runtime_error = None;
            self.last_render = -1.;
            self.status = "Renderer configuration applied".into();
        }
        let graph_drag_active = self.graph_canvas.node_drag_active
            || self
                .engine_panes
                .values()
                .chain(self.project_panes.values())
                .any(|pane| pane.graph_canvas.node_drag_active);
        if !graph_drag_active
            && self.history_dirty
            && self.last_tick - self.history_edit_time > 0.45
        {
            self.flush_history();
        }
        let ready = self
            .rust_edits
            .iter()
            .filter(|(_, time)| self.last_tick - **time > 0.65)
            .map(|(id, _)| id.clone())
            .collect::<Vec<_>>();
        for id in ready {
            self.rust_edits.remove(&id);
            if self.is_game_source(&id)
                && !self.document.root.nodes.iter().any(|node| {
                    self.registry.script_mode(&node.module).is_some()
                        && node
                            .params
                            .get("source_id")
                            .and_then(serde_json::Value::as_str)
                            == Some(id.as_str())
                })
            {
                // Game instances use explicit Apply and their own host/state.
                // Do not start a second, invisible legacy preview compilation.
                continue;
            }
            if let Some(source) = self.document.custom_sources.get(&id) {
                let update = self.is_update_id(&id);
                if update || self.scripts.has_active(&id) {
                    self.scripts.request(
                        &id,
                        source,
                        if update {
                            ScriptKind::Update
                        } else {
                            ScriptKind::Speed
                        },
                    );
                }
            }
        }
    }

    fn graph(&self) -> &Graph {
        let mut graph = &self.document.root;
        for &index in &self.graph_path {
            match graph
                .nodes
                .get(index)
                .and_then(|node| node.subgraph.as_deref())
            {
                Some(inner) => graph = inner,
                None => break,
            }
        }
        graph
    }

    fn graph_mut(&mut self) -> &mut Graph {
        fn descend<'a>(graph: &'a mut Graph, path: &[usize]) -> &'a mut Graph {
            if let Some((&index, rest)) = path.split_first()
                && index < graph.nodes.len()
                && graph.nodes[index].subgraph.is_some()
            {
                return descend(graph.nodes[index].subgraph.as_deref_mut().unwrap(), rest);
            }
            graph
        }
        descend(&mut self.document.root, &self.graph_path)
    }

    fn advance_document_revision(&mut self) {
        self.game_workbench.cancel_graph_apply();
        self.composition_edit.clear_feedback();
        self.document_revision = self
            .document_revision
            .checked_add(1)
            .expect("Editor document revision exhausted");
    }

    fn changed(&mut self, rebuild: bool) {
        self.advance_document_revision();
        self.overview.invalidate(self.last_tick);
        self.game_workbench
            .reconcile_template_drafts(self.document.game.as_ref());
        if self.document.game.is_some()
            && let Some(active_kind) = self.game_workbench.game_world_kind()
            && let Ok(kind) = crate::game_host::selected_world_kind(&self.document, &self.registry)
            && active_kind != kind
        {
            self.game_workbench.stop();
            self.playing = false;
        }
        if self.authoring_intent && self.can_author_engine() {
            self.policy_baseline = self.document.clone();
        }
        self.dirty = true;
        self.history_dirty = true;
        self.history_edit_time = self.last_tick;
        if rebuild {
            self.rebuild();
        }
    }

    fn prepares_renderer_in_background(&self) -> bool {
        registered_renderer(&self.document, &self.registry)
            .and_then(|node| self.registry.renderer_adapter(&node.module))
            .is_some_and(|adapter| adapter.prepares_in_background())
    }

    fn rebuild(&mut self) {
        self.diagnostics = validate_graph(&self.document, &self.registry);
        if self.prepares_renderer_in_background()
            || (self.runtime.is_some()
                && registered_renderer(&self.document, &self.registry).is_none())
        {
            let backend_root = self
                .distribution
                .as_ref()
                .map(|distribution| distribution.package_root.clone())
                .unwrap_or_else(project::source_root);
            self.preview_builder
                .request_at(&self.document, &self.registry, &backend_root);
            self.last_render = -1.;
            return;
        }
        self.preview_builder.cancel();
        match Runtime::from_document(&self.document, &self.registry) {
            Ok(mut runtime) => {
                let authored = runtime
                    .objects()
                    .unwrap_or_default()
                    .into_iter()
                    .map(|o| o.id)
                    .collect();
                let retained = self
                    .runtime
                    .as_mut()
                    .is_some_and(|previous| runtime.adopt_world(previous));
                if let Err(error) = runtime.apply_project_settings(self.time) {
                    self.runtime_error = Some(error.into());
                    self.playing = false;
                }
                self.runtime = Some(runtime);
                self.runtime_error = None;
                if !retained {
                    self.authored_object_ids = authored;
                    self.time = 0.;
                }
            }
            Err(error) => {
                self.runtime = None;
                self.runtime_error = Some(error.to_string());
            }
        }
        self.last_render = -1.;
    }

    fn parse_custom(&mut self) {
        self.code_canvas.pending = None;
        if let Some(source) = self.document.custom_sources.get(&self.current_source) {
            if self.is_update_source() {
                match CommandProgram::parse(source) {
                    Ok(program) => {
                        self.command_program = Some(program);
                        self.program = None;
                        self.source_error = None
                    }
                    Err(error) => {
                        self.source_error = Some(error.to_string());
                    }
                }
                return;
            }
            self.command_program = None;
            match CustomProgram::parse(source) {
                Ok(program) => {
                    self.program = Some(program);
                    self.source_error = None;
                }
                Err(error) => {
                    self.source_error = Some(error.to_string());
                }
            }
        } else {
            self.source_error = Some("Custom source is missing".into());
            self.program = None;
            self.command_program = None;
        }
    }

    fn code_layout_keys(&self) -> BTreeMap<String, String> {
        if let Some(program) = &self.command_program {
            return crate::layout::signatures(
                program
                    .nodes()
                    .iter()
                    .map(|n| {
                        (
                            n.id.clone(),
                            serde_json::to_value(&n.kind).expect("serializable node"),
                        )
                    })
                    .collect(),
                program.edges(),
            );
        }
        self.program
            .as_ref()
            .map(|program| {
                crate::layout::signatures(
                    program
                        .nodes()
                        .iter()
                        .map(|n| {
                            (
                                n.id.clone(),
                                serde_json::to_value(&n.kind).expect("serializable node"),
                            )
                        })
                        .collect(),
                    program.edges(),
                )
            })
            .unwrap_or_default()
    }

    fn persist_code_positions(&mut self) {
        fn visit(
            graph: &mut Graph,
            key: &str,
            value: &serde_json::Value,
            keys: &serde_json::Value,
            registry: &ModuleRegistry,
        ) {
            for node in &mut graph.nodes {
                if registry.script_mode(&node.module).is_some()
                    && node
                        .params
                        .get("source_id")
                        .and_then(serde_json::Value::as_str)
                        == Some(key)
                {
                    node.params["code_layout"] = value.clone();
                    node.params["code_layout_keys"] = keys.clone();
                }
                if let Some(inner) = &mut node.subgraph {
                    visit(inner, key, value, keys, registry);
                }
            }
        }
        if let Ok(value) = serde_json::to_value(&self.code_positions) {
            let keys = serde_json::to_value(self.code_layout_keys()).expect("serializable layout");
            visit(
                &mut self.document.root,
                &self.current_source,
                &value,
                &keys,
                &self.registry,
            );
        }
    }

    fn restore_code_positions(&mut self) {
        fn find(
            graph: &Graph,
            key: &str,
            registry: &ModuleRegistry,
        ) -> Option<(serde_json::Value, Option<serde_json::Value>)> {
            for node in &graph.nodes {
                if registry.script_mode(&node.module).is_some()
                    && node
                        .params
                        .get("source_id")
                        .and_then(serde_json::Value::as_str)
                        == Some(key)
                {
                    return node
                        .params
                        .get("code_layout")
                        .cloned()
                        .map(|v| (v, node.params.get("code_layout_keys").cloned()));
                }
                if let Some(inner) = &node.subgraph
                    && let Some(value) = find(inner, key, registry)
                {
                    return Some(value);
                }
            }
            None
        }
        self.code_positions = find(&self.document.root, &self.current_source, &self.registry)
            .map(|(positions, keys)| {
                let positions = serde_json::from_value::<BTreeMap<String, [f32; 2]>>(positions)
                    .unwrap_or_default();
                let keys =
                    keys.and_then(|v| serde_json::from_value::<BTreeMap<String, String>>(v).ok());
                keys.map(|keys| crate::layout::remap(&positions, &keys, &self.code_layout_keys()))
                    .unwrap_or(positions)
            })
            .unwrap_or_default();
    }

    fn parse_document_draft(&self) -> Result<GraphDocument, String> {
        let value = module_engine_project::parse_authored_json(&self.json_draft)?;
        serde_json::from_value(value).map_err(|error| error.to_string())
    }

    fn apply_json(&mut self) -> bool {
        self.refresh_json_draft();
        if let Err(error) = self.require_resolved_module_tools("applying JSON") {
            self.status = error;
            return false;
        }
        if self.game_workbench.has_graph_draft() {
            self.status = "Apply or discard the Gameplay Systems draft before applying JSON".into();
            return false;
        }
        match self.parse_document_draft() {
            Ok(document) => {
                if let Err(error) = self.validate_file_bindings(&document) {
                    self.status = error;
                    return false;
                }
                self.apply_validated_json(document);
                self.status = "File applied. Graph validation updated.".into();
                true
            }
            Err(error) => {
                self.status = format!("JSON was not applied: {error}");
                false
            }
        }
    }

    fn validate_file_bindings(&self, candidate: &GraphDocument) -> Result<(), String> {
        let changed_graph = candidate.root != self.document.root;
        if changed_graph {
            self.registry
                .validate_connected_render_bindings(candidate)?;
            post_effect_packages::validate_bound_ports(candidate, &self.registry)?;
            if let Ok(route) = self.registry.render_route(candidate)
                && self
                    .registry
                    .render_route(&self.document)
                    .ok()
                    .is_none_or(|current| {
                        !current
                            .renderer
                            .execution_eq_with_registry(route.renderer, &self.registry)
                    })
            {
                self.registry
                    .validate_renderer_controls(
                        route.renderer,
                        candidate,
                        &module_engine_core::RenderOverrides::default(),
                    )
                    .map_err(|error| {
                        format!(
                            "Input '{}.frame' from '{}': {error}",
                            route.viewport.id, route.renderer.id
                        )
                    })?;
            }
        }
        if (changed_graph || candidate.custom_sources != self.document.custom_sources)
            && let Some(error) =
                module_engine_core::root_script_binding_errors(candidate, &self.registry)
                    .into_iter()
                    .next()
        {
            return Err(error.message);
        }
        if let Some(game) = &candidate.game {
            crate::game_ui::validate_update_sources(
                &game.execution,
                &self.registry,
                &candidate.custom_sources,
            )
            .map_err(|error| {
                format!("{}: {error}", module_engine_script::SCRIPT_RUNTIME_CONTRACT)
            })?;
        }
        self.validate_candidate(candidate, self.can_author_engine())?;
        if candidate.engine_profile.is_some() || self.document.engine_profile.is_some() {
            let backend = self
                .distribution
                .as_ref()
                .map(|distribution| distribution.package_root.clone())
                .unwrap_or_else(project::source_root);
            crate::engine_profiles::validate(candidate, &backend)?;
        }
        Ok(())
    }

    /// Install a validated candidate after explicit Apply or successful Save As.
    /// Preparing or cancelling a file dialog must never call this state boundary.
    fn apply_validated_json(&mut self, document: GraphDocument) {
        if document.game != self.document.game
            || document.custom_sources != self.document.custom_sources
        {
            self.game_workbench.stop();
            if document.game.is_some() {
                self.playing = false;
            }
        }
        self.document = document;
        if self.can_author_engine() {
            self.policy_baseline = self.document.clone();
        }
        self.graph_path.clear();
        self.graph_canvas.selected = None;
        self.graph_canvas.pending = None;
        self.code_canvas.selected = None;
        self.program = None;
        self.command_program = None;
        self.json_dirty = false;
        self.code_positions.clear();
        self.changed(true);
        self.parse_custom();
        self.restore_code_positions();
        self.compile_connected_scripts();
    }

    fn save(&mut self) -> bool {
        let candidate = match self.file_operation_candidate() {
            Ok(candidate) => candidate,
            Err(error) => {
                self.status = error;
                return false;
            }
        };
        self.save_candidate(candidate)
    }

    fn save_candidate(&mut self, candidate: GraphDocument) -> bool {
        let result = self
            .source_files
            .as_ref()
            .map_err(Clone::clone)
            .and_then(|state| {
                project::save_with_source_state(Path::new(&self.path), &candidate, state)
            });
        match result {
            Ok(state) => {
                // Publication succeeds before pending JSON becomes authored data.
                if self.json_dirty {
                    self.apply_validated_json(candidate);
                }
                self.flush_history();
                self.source_files = Ok(state);
                self.scene_source_ui.external_error = None;
                self.dirty = false;
                self.status = format!("Saved: {}", self.path);
                true
            }
            Err(error) => {
                self.status = error;
                false
            }
        }
    }

    /// The file editor is a transaction: resolve its draft before editing the
    /// shared document in another view, so later saving cannot replace newer work.
    fn finish_tab_change(&mut self, previous: Tab) {
        if previous == Tab::File && self.tab != Tab::File && self.json_dirty && !self.apply_json() {
            self.tab = Tab::File;
        }
    }

    fn discard_json_draft(&mut self) {
        self.json_draft = serde_json::to_string_pretty(&self.document).unwrap_or_default();
        self.json_dirty = false;
        self.status = "JSON draft discarded. Showing the current document.".into();
    }

    fn load(&mut self) -> bool {
        match project::open_with_source_state(&PathBuf::from(&self.path)) {
            Ok(loaded) => {
                let document = loaded.document;
                let source_files = loaded.files;
                let requested = self
                    .distribution
                    .as_ref()
                    .filter(|p| p.profile == crate::distribution::DistributionProfile::Team)
                    .map(|p| p.profile);
                let distribution = match crate::distribution::detect(
                    &PathBuf::from(&self.path),
                    &document,
                    requested,
                )
                .and_then(|p| p.validate_document(&document).map(|_| p))
                {
                    Ok(p) => p,
                    Err(error) => {
                        self.status = error;
                        return false;
                    }
                };
                let registry = match host::registry_at(&distribution.package_root) {
                    Ok(registry) => registry,
                    Err(error) => {
                        self.status = error;
                        return false;
                    }
                };
                self.registry = registry;
                self.game_workbench =
                    crate::game_ui::GameWorkbench::with_modules(self.registry.clone());
                self.game_workbench
                    .set_gpu_presentation(self.gpu_bridge.clone());
                self.game_workbench
                    .set_deferred_preparation(self.interactive_ui);
                self.game_workbench
                    .set_background_game(self.interactive_ui, None);
                self.game_preparation_error = None;
                self.game_execution_error = None;
                if document.game.is_some() {
                    self.playing = false;
                }
                self.authored_object_ids.clear();
                self.distribution = Some(distribution);
                self.policy_baseline = document.clone();
                self.document = document;
                self.advance_document_revision();
                self.source_files = Ok(source_files);
                self.scene_source_ui = Default::default();
                self.load_personal_layouts();
                self.scripts = match self.distribution.as_ref().map(|p| p.compile_root()) {
                    Some(Ok(root)) => Scripts::with_root(root),
                    Some(Err(error)) => Scripts::disabled(error),
                    None => Scripts::disabled("Distribution unavailable".into()),
                };
                if let Err(error) = self.scripts.set_asset_root(&self.project_asset_root()) {
                    self.status = error;
                }
                self.preview_builder = PreviewBuilder::new();
                self.preview_builder.set_presentation_target(
                    self.gpu_bridge.as_ref().map(|bridge| bridge.target()),
                );
                self.runtime = None;
                self.authored_object_ids.clear();
                self.time = 0.;
                self.rust_edits.clear();
                self.graph_path.clear();
                self.graph_canvas.selected = None;
                self.graph_canvas.pending = None;
                self.code_canvas.selected = None;
                self.program = None;
                self.command_program = None;
                self.code_positions.clear();
                self.json_dirty = false;
                self.json_draft = serde_json::to_string_pretty(&self.document).unwrap_or_default();
                if !self
                    .document
                    .custom_sources
                    .contains_key(&self.current_source)
                {
                    self.current_source = self
                        .document
                        .custom_sources
                        .keys()
                        .next()
                        .cloned()
                        .unwrap_or_default();
                }
                self.rebuild();
                self.parse_custom();
                self.restore_code_positions();
                self.dirty = false;
                self.history = SnapshotHistory::new(self.document.clone(), 200);
                self.history_dirty = false;
                self.compile_connected_scripts();
                self.adopt_module_tool_document();
                self.status = format!("Opened: {}", self.path);
                true
            }
            Err(error) => {
                self.status = error;
                false
            }
        }
    }

    fn switch_world(&mut self, kind: WorldKind) {
        if !self.resolve_node_drafts_before("replacing modules") {
            return;
        }
        if !self.can_author_engine() {
            self.status = "Engine authoring unavailable in this profile/source package".into();
            return;
        }
        if self.json_dirty || kind == WorldKind::Custom {
            return;
        }
        let Some((module, metadata)) =
            self.registry
                .world_module_for_kind(kind)
                .and_then(|module| {
                    self.registry
                        .world_metadata(module)
                        .map(|metadata| (module, metadata))
                })
        else {
            self.status = format!(
                "World input {} has no installed provider for {kind:?}",
                module_engine_core::WORLD_STORE_CONTRACT
            );
            return;
        };
        let world = match self.registry.render_route(&self.document) {
            Ok(route) => route.world,
            Err(error) => {
                self.status = error;
                return;
            }
        };
        if world.module == module {
            return;
        }
        if let Err(error) = (metadata.validate_params)(&world.params) {
            self.status = format!(
                "World selection rejected: Input '{}' ({}) for '{module}': {error}",
                world.id,
                module_engine_core::WORLD_STORE_CONTRACT
            );
            return;
        }
        let mut candidate = self.document.clone();
        let node = candidate
            .root
            .nodes
            .iter_mut()
            .find(|node| node.id == world.id)
            .expect("the selected world is in the cloned root graph");
        node.module = module.into();
        if let Some(distribution) = &self.distribution
            && candidate.engine_profile.is_some()
        {
            let result = host::composition_at(&distribution.package_root).and_then(|composition| {
                module_engine_project::EngineProfile::bind_world_store(
                    &mut candidate,
                    &composition,
                )?;
                module_engine_project::EngineProfile::from_document(&candidate)?.validate_with_sdk(
                    &candidate,
                    &composition,
                    Some(&module_engine_core::SdkIdentity::current()),
                )
            });
            if let Err(error) = result {
                self.status = format!(
                    "World selection rejected: Input '{}' ({}) for '{module}': {error}",
                    world.id,
                    module_engine_core::WORLD_STORE_CONTRACT
                );
                return;
            }
        }
        self.document = candidate;
        self.game_workbench.stop();
        if self.document.game.is_some() {
            self.playing = false;
        }
        self.policy_baseline = self.document.clone();
        self.changed(true);
        self.status =
            "World module changed. The renderer and its internal graph are preserved.".into();
    }

    fn add_node(&mut self, module: &str) {
        self.add_node_at(module, None);
    }
    fn add_node_at(&mut self, module: &str, position: Option<[f32; 2]>) {
        if !self.can_author_engine() {
            self.status = "Engine authoring unavailable in this profile/source package".into();
            return;
        }
        if self.json_dirty {
            return;
        }
        if !self.module_available_here(module) {
            self.status = "This module is unavailable in the selected graph.".into();
            return;
        }
        self.flush_history();
        let count = self.graph().nodes.len();
        let mut index = count + 1;
        let id = loop {
            let id = format!("node_{index}");
            if !self.graph().nodes.iter().any(|n| n.id == id) {
                break id;
            }
            index += 1;
        };
        let label = self
            .registry
            .descriptor(module)
            .map(|d| d.label.clone())
            .unwrap_or_else(|| module.into());
        let script_mode = self.registry.script_mode(module);
        let pass_role = stock_pass_role(&self.registry, module);
        let params = match module {
            _ if self.registry.has_role(module, ModuleRole::ScalarValue) => {
                serde_json::json!({"value":1.0})
            }
            _ if pass_role == Some(PassRole::AmbientOcclusion) => {
                serde_json::json!({"strength":0.8,"enabled":true})
            }
            _ if tone_control(&self.registry, module) == Some("mode") => {
                serde_json::json!({"exposure":1.0,"mode":"aces"})
            }
            _ if pass_role == Some(PassRole::SpatialAntialiasing) => {
                serde_json::json!({"enabled":true})
            }
            _ if script_mode.is_some() => {
                serde_json::json!({"source_id":unused_source_id(&self.document.custom_sources, &format!("custom_{id}"))})
            }
            _ if self
                .registry
                .has_role(module, ModuleRole::ShaderManifestPorts) =>
            {
                serde_json::json!({"source_id":unused_source_id(&self.document.shader_sources, &format!("hlsl_{id}")),"manifest":module_engine_vulkan::custom_compute_manifest(),"gain":1.0})
            }
            "interface.input" => serde_json::json!({"port":"scene","data_type":"Scene3D"}),
            "interface.output" => serde_json::json!({"port":"frame","data_type":"Frame3D"}),
            _ => serde_json::json!({}),
        };
        let mut node = make_node(
            &id,
            module,
            &label,
            [
                120. + (count % 3) as f32 * 225.,
                90. + (count / 3) as f32 * 155.,
            ],
            params,
        );
        let node_size = |node: &module_engine_core::Node| {
            let (inputs, outputs) = node_ports(node, &self.registry).unwrap_or_default();
            Vec2::new(
                canvas::NODE_WIDTH,
                62. + 25. * inputs.len().max(outputs.len()).max(1) as f32,
            )
        };
        let occupied = self
            .graph()
            .nodes
            .iter()
            .map(|node| {
                egui::Rect::from_min_size(node.position.into(), node_size(node)).expand(12.)
            })
            .collect::<Vec<_>>();
        for index in count..count + 1024 {
            let position = [
                120. + (index % 3) as f32 * 225.,
                90. + (index / 3) as f32 * 155.,
            ];
            let rect = egui::Rect::from_min_size(position.into(), node_size(&node));
            if occupied.iter().all(|other| !other.intersects(rect)) {
                node.position = position;
                break;
            }
        }
        if let Some(position) = position {
            node.position = position;
        }
        if let Some(canvas) = self.graph_canvas.layout.rect {
            let size = node_size(&node) * self.graph_canvas.zoom;
            let position = Vec2::from(node.position) * self.graph_canvas.zoom;
            let screen =
                egui::Rect::from_min_size(canvas.min + self.graph_canvas.pan + position, size);
            if !canvas.shrink(12.).contains_rect(screen) {
                self.graph_canvas.pan = canvas.size() * 0.5 - position - size * 0.5;
                if size.y > canvas.height() - 24. {
                    self.graph_canvas.pan.y = 12. - position.y;
                }
            }
        }
        node.subgraph = self
            .registry
            .renderer_adapter(module)
            .and_then(|adapter| adapter.default_graph())
            .map(Box::new);
        if script_mode == Some(ScriptMode::Scalar) {
            let key = node.params["source_id"].as_str().unwrap().to_owned();
            self.document.custom_sources.insert(key, demo_source());
        }
        if script_mode == Some(ScriptMode::Update) {
            let key = node.params["source_id"].as_str().unwrap().to_owned();
            self.document
                .custom_sources
                .insert(key, module_engine_script::command_demo_source());
        }
        if self
            .registry
            .has_role(module, ModuleRole::ShaderManifestPorts)
        {
            let key = node.params["source_id"].as_str().unwrap().to_owned();
            self.document
                .shader_sources
                .insert(key, module_engine_vulkan::demo_custom_compute_source());
        }
        self.graph_mut().nodes.push(node);
        // Pass IDs are local to each renderer. Only the renderer wired to the
        // viewport owns the global Project controls.
        if self.graph_path.len() == 1
            && registered_pass_renderer(&self.document, &self.registry).is_some_and(|renderer| {
                self.document
                    .root
                    .nodes
                    .get(self.graph_path[0])
                    .is_some_and(|n| n.id == renderer.id)
            })
        {
            properties::expose_new_gpu_pass(&mut self.document, &self.registry, &id);
        }
        self.graph_canvas.selected = Some(id);
        self.policy_baseline = self.document.clone();
        self.changed(true);
        self.flush_history();
        self.status = "Node added. Connect its compatible pins.".into();
    }

    fn engine_nodes(&self) -> Vec<CanvasNode> {
        self.graph()
            .nodes
            .iter()
            .map(|node| {
                let (inputs, outputs) = node_ports(node, &self.registry).unwrap_or_default();
                CanvasNode {
                    id: node.id.clone(),
                    label: node.label.clone(),
                    subtitle: node.module.clone(),
                    position: node.position,
                    inputs: inputs
                        .into_iter()
                        .map(|p| CanvasPort {
                            name: p.name,
                            data_type: p.data_type,
                        })
                        .collect(),
                    outputs: outputs
                        .into_iter()
                        .map(|p| CanvasPort {
                            name: p.name,
                            data_type: p.data_type,
                        })
                        .collect(),
                    expandable: node.subgraph.is_some()
                        || self.registry.script_mode(&node.module).is_some()
                        || self
                            .registry
                            .has_role(&node.module, ModuleRole::ShaderManifestPorts),
                    opaque: false,
                }
            })
            .collect()
    }

    fn engine_actions(&mut self, actions: Vec<CanvasAction>) {
        if !self.can_author_engine() {
            self.status = "Engine authoring unavailable in this profile/source package".into();
            return;
        }
        if self.json_dirty {
            return;
        }
        let mut moved = false;
        for action in actions {
            if moved && !matches!(&action, CanvasAction::Move(..)) {
                self.changed(false);
                moved = false;
            }
            match action {
                CanvasAction::Add(module, position) => self.add_node_at(&module, Some(position)),
                CanvasAction::DeleteSelection { nodes, edges } => {
                    self.delete_engine_selection(&nodes, &edges)
                }
                CanvasAction::Select(id) => {
                    self.graph_canvas.selected = Some(id);
                }
                CanvasAction::Move(id, pos) => {
                    if let Some(node) = self.graph_mut().nodes.iter_mut().find(|n| n.id == id)
                        && node.position != pos
                    {
                        node.position = pos;
                        moved = true;
                    }
                }
                CanvasAction::Open(id) => {
                    if let Some(index) = self.graph().nodes.iter().position(|n| n.id == id) {
                        let node = &self.graph().nodes[index];
                        if node.subgraph.is_some() {
                            let gpu = has_render_pass_graph(&self.registry, &node.module);
                            self.graph_path.push(index);
                            self.graph_canvas.home();
                            self.graph_canvas.zoom = if gpu { 0.48 } else { 0.9 };
                            self.graph_canvas.selected = None;
                        } else if self.registry.script_mode(&node.module).is_some()
                            && let Some(source) = node
                                .params
                                .get("source_id")
                                .and_then(serde_json::Value::as_str)
                        {
                            let next = source.to_owned();
                            if self.current_source != next {
                                self.program = None;
                                self.command_program = None;
                                self.code_canvas.selected = None;
                                self.code_positions.clear();
                            }
                            self.current_source = next;
                            self.tab = Tab::Custom;
                            self.parse_custom();
                            self.restore_code_positions();
                        } else if self
                            .registry
                            .has_role(&node.module, ModuleRole::ShaderManifestPorts)
                        {
                            self.current_shader = node
                                .params
                                .get("source_id")
                                .and_then(serde_json::Value::as_str)
                                .unwrap_or_default()
                                .to_owned();
                            self.tab = Tab::Shader;
                        }
                    }
                }
                CanvasAction::Connect {
                    from_node,
                    from_port,
                    to_node,
                    to_port,
                } => {
                    if let Some(error) = graph_connection_error(
                        self.graph(),
                        &self.registry,
                        &from_node,
                        &from_port,
                        &to_node,
                        &to_port,
                    ) {
                        self.graph_canvas.message = Some(error.clone());
                        self.status = error;
                        continue;
                    }
                    self.flush_history();
                    let before = self.graph().clone();
                    self.graph_mut()
                        .edges
                        .retain(|e| e.to_node != to_node || e.to_port != to_port);
                    self.graph_mut()
                        .edges
                        .push(make_edge(&from_node, &from_port, &to_node, &to_port));
                    let diagnostics = validate_graph(&self.document, &self.registry);
                    if diagnostics
                        .iter()
                        .any(|d| d.severity == Severity::Error && d.message.contains("cycle"))
                    {
                        *self.graph_mut() = before;
                        self.status = "Connection rejected: it creates a dependency cycle.".into();
                    } else {
                        self.changed(true);
                        self.flush_history();
                        self.status = "Connection updated.".into();
                    }
                }
                CanvasAction::DeleteEdge(index) => {
                    if index < self.graph().edges.len() {
                        self.flush_history();
                        self.graph_mut().edges.remove(index);
                        self.changed(true);
                        self.flush_history();
                    }
                }
            }
        }
        if moved {
            self.changed(false);
        }
    }

    fn code_nodes(&self) -> Vec<CanvasNode> {
        if let Some(program) = &self.command_program {
            return program
                .nodes()
                .iter()
                .map(|node| CanvasNode {
                    id: node.id.clone(),
                    label: node.label.clone(),
                    subtitle: match &node.kind {
                        CommandNodeKind::WorldCommand { .. } => "world command",
                        CommandNodeKind::RenderCommand { .. } => "render command",
                        CommandNodeKind::Number { .. } => "Rust numeric literal",
                        CommandNodeKind::Text { .. } => "Rust string",
                        CommandNodeKind::Boolean { .. } => "Rust bool",
                        CommandNodeKind::Opaque { .. } => "Rust fragment (text)",
                    }
                    .into(),
                    position: self
                        .code_positions
                        .get(&node.id)
                        .copied()
                        .unwrap_or(node.position),
                    inputs: program
                        .node_input_types(&node.id)
                        .iter()
                        .enumerate()
                        .map(|(index, kind)| CanvasPort {
                            name: index.to_string(),
                            data_type: kind.clone(),
                        })
                        .collect(),
                    outputs: program
                        .node_output_type(&node.id)
                        .map(|kind| {
                            vec![CanvasPort {
                                name: "value".into(),
                                data_type: kind.into(),
                            }]
                        })
                        .unwrap_or_default(),
                    expandable: false,
                    opaque: matches!(node.kind, CommandNodeKind::Opaque { .. }),
                })
                .collect();
        }
        let Some(program) = &self.program else {
            return vec![];
        };
        program
            .nodes()
            .iter()
            .map(|node| {
                let count = match node.kind {
                    CodeNodeKind::Input { .. } | CodeNodeKind::Number { .. } => 0,
                    CodeNodeKind::Binary { .. } => 2,
                    CodeNodeKind::Output => 1,
                    _ => program
                        .edges()
                        .iter()
                        .filter(|e| e.to == node.id)
                        .map(|e| e.input + 1)
                        .max()
                        .unwrap_or(0),
                };
                let data_type = if program.node_is_scalar(&node.id) {
                    "f64"
                } else {
                    "UnknownRust"
                };
                CanvasNode {
                    id: node.id.clone(),
                    label: node.label.clone(),
                    subtitle: match &node.kind {
                        CodeNodeKind::Input { .. } => "input: f64",
                        CodeNodeKind::Number { .. } => "literal: f64",
                        CodeNodeKind::Binary { .. } => "Rust arithmetic",
                        CodeNodeKind::Call { .. } => "Rust call",
                        CodeNodeKind::Output => "return: f64",
                        CodeNodeKind::Opaque { .. } => "Rust fragment (text)",
                    }
                    .into(),
                    position: self
                        .code_positions
                        .get(&node.id)
                        .copied()
                        .unwrap_or([node.position[0] * 1.25, node.position[1] * 1.8]),
                    inputs: (0..count)
                        .map(|i| CanvasPort {
                            name: i.to_string(),
                            data_type: data_type.into(),
                        })
                        .collect(),
                    outputs: if matches!(node.kind, CodeNodeKind::Output) {
                        vec![]
                    } else {
                        vec![CanvasPort {
                            name: "value".into(),
                            data_type: data_type.into(),
                        }]
                    },
                    expandable: false,
                    opaque: matches!(node.kind, CodeNodeKind::Opaque { .. }),
                }
            })
            .collect()
    }

    fn sync_program_source(&mut self, topology_changed: bool) {
        if !self.can_edit_source(&self.current_source) {
            return;
        }
        if let Some(program) = &self.command_program {
            self.document
                .custom_sources
                .insert(self.current_source.clone(), program.source().into());
            self.source_error = None;
            self.rust_edits
                .insert(self.current_source.clone(), self.last_tick);
            self.changed(false);
            return;
        }
        if let Some(program) = &self.program {
            self.document
                .custom_sources
                .insert(self.current_source.clone(), program.source().into());
            self.source_error = None;
            if topology_changed {
                self.code_canvas.selected = None;
                self.code_canvas.pending = None;
                self.restore_code_positions();
                self.persist_code_positions();
            }
            self.changed(false);
            self.rust_edits
                .insert(self.current_source.clone(), self.last_tick);
        }
    }

    fn code_actions(&mut self, actions: Vec<CanvasAction>) {
        if !self.can_edit_source(&self.current_source) {
            return;
        }
        if self.source_error.is_some() {
            return;
        }
        for action in actions {
            match action {
                CanvasAction::Move(id, pos) => {
                    self.code_positions.insert(id, pos);
                    self.persist_code_positions();
                    self.changed(false);
                }
                CanvasAction::Connect {
                    from_node,
                    to_node,
                    to_port,
                    ..
                } => {
                    if let Some(program) = &mut self.command_program {
                        match program.connect(&from_node, &to_node, to_port.parse().unwrap_or(0)) {
                            Ok(()) => {
                                self.sync_program_source(true);
                                self.status = "Rust commands updated".into();
                            }
                            Err(error) => self.status = error.to_string(),
                        }
                        continue;
                    }
                    if let Some(program) = &mut self.program {
                        match program.connect(&from_node, &to_node, to_port.parse().unwrap_or(0)) {
                            Ok(()) => {
                                self.sync_program_source(true);
                                self.status = "Graph changed; Rust source updated.".into();
                            }
                            Err(error) => self.status = error.to_string(),
                        }
                    }
                }
                CanvasAction::DeleteEdge(_) => self.status =
                    "Removing a Rust expression input requires a valid replacement in text mode."
                        .into(),
                _ => {}
            }
        }
    }

    fn tick_simulation(&mut self, dt: f64) {
        if self.playing
            && let Err(error) = self.require_resolved_module_tools("Play")
        {
            self.playing = false;
            self.status = error;
            return;
        }
        if self.document.game.is_none() {
            // Graph previews have no simulation. Never run a second world.
            self.playing = false;
            return;
        }
        // Game may already be open before Play. Refresh its stopped copy
        // from author data before graphics sync can accept that document.
        if (self.playing || self.game_workbench.has_game_host())
            && let Err(error) = self.game_context().and_then(|(root, compile, kind)| {
                self.game_workbench
                    .ensure(&self.document, &root, compile.as_deref(), kind)
            })
        {
            self.game_preparation_error = Some((error.clone(), error.clone()));
            self.game_workbench.suspend_game_execution();
            self.runtime_error = Some(error);
            self.playing = false;
            return;
        }
        if let Err(error) = self.game_workbench.sync_graphics(&self.document) {
            let displayed = format!("Graphics update rejected; previous renderer active: {error}");
            self.game_preparation_error = Some((error, displayed.clone()));
            self.runtime_error = Some(displayed);
        }
        if let Err(error) = self.game_workbench.tick(dt, self.playing) {
            self.game_execution_error = Some(error.clone());
            self.runtime_error = Some(error);
            self.playing = false;
        }
        if self.game_workbench.take_restart_recovered()
            && self
                .game_execution_error
                .as_ref()
                .is_some_and(|error| self.runtime_error.as_ref() == Some(error))
        {
            self.runtime_error = None;
            self.game_execution_error = None;
        }
    }

    pub fn draw(&mut self, ui: &mut egui::Ui) {
        self.draw_workspaces(ui);
    }

    pub(super) fn project_asset_root(&self) -> std::path::PathBuf {
        std::path::Path::new(&self.path)
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
            .unwrap_or(std::path::Path::new("."))
            .to_path_buf()
    }

    pub(super) fn game_scene_panel(&mut self, ui: &mut egui::Ui) {
        let (root, compile, kind) = match self.game_context() {
            Ok(context) => context,
            Err(error) => {
                self.game_workbench.error = Some(error.clone());
                ui.colored_label(Color32::LIGHT_RED, error);
                return;
            }
        };
        let was_playing = self.playing;
        let old = self.document.game.clone();
        if self.game_workbench.scene_ui(
            ui,
            &mut self.document,
            &root,
            compile.as_deref(),
            kind,
            &mut self.playing,
        ) {
            let validation = self.validate_candidate(&self.document, false);
            if let Err(error) = validation {
                self.document.game = old;
                self.game_workbench.error = Some(format!("Scene change rejected: {error}"));
            } else {
                self.changed(false);
            }
        }
        if !was_playing && self.playing {
            if let Err(error) = self.require_resolved_module_tools("Play") {
                self.playing = false;
                self.status = error;
                return;
            }
            self.cancel_active_scene_gestures();
            // Refresh in place if cancelling an unfinished author gesture
            // changed the source after Game's local Play button was pressed.
            if let Err(error) =
                self.game_workbench
                    .ensure(&self.document, &root, compile.as_deref(), kind)
            {
                self.runtime_error = Some(error);
                self.playing = false;
            }
        }
    }
    fn graph_policy(&self, candidate: &GraphDocument) -> Result<(), String> {
        if self.playing || self.game_workbench.is_play_session() {
            return Err("Stop Play before applying the graph draft".into());
        }
        if self.json_dirty || self.scene_gesture.is_some() || self.workflow.blocks_document_edits()
        {
            return Err("Finish the current project edit before applying the graph draft".into());
        }
        self.validate_candidate(candidate, self.can_author_engine())?;
        if let Some(distribution) = &self.distribution
            && candidate
                .game
                .as_ref()
                .is_some_and(|game| !crate::game_host::script_ids(game, &self.registry).is_empty())
        {
            distribution.check_custom_consent()?;
        }
        Ok(())
    }

    fn start_graph_apply(&mut self, candidate: GraphDocument, root: &Path) -> Result<(), String> {
        self.graph_policy(&candidate)?;
        let kind = crate::game_host::selected_world_kind(&candidate, &self.registry)?;
        self.game_workbench.begin_graph_apply(
            &self.document,
            self.document_revision,
            candidate,
            root,
            kind,
        )
    }

    fn poll_graph_apply(&mut self) -> Result<(), String> {
        let Some(ready) = self
            .game_workbench
            .poll_graph_apply(&self.document, self.document_revision)?
        else {
            return Ok(());
        };
        let policy = self.graph_policy(&ready.document);
        if policy.is_ok() {
            self.flush_history();
        }
        if self
            .game_workbench
            .finish_graph_apply(&mut self.document, ready, policy)?
        {
            self.changed(false);
            self.flush_history();
        }
        self.status = "Gameplay graph applied".into();
        Ok(())
    }

    fn reject_graph_apply(&mut self, error: String) {
        self.status = format!("Graph not applied. Previous graph preserved. {error}");
        self.game_workbench.error = Some(self.status.clone());
    }

    pub(super) fn game_systems_panel(&mut self, ui: &mut egui::Ui) {
        let (root, _) = self.configure_game_roots();
        if self
            .game_workbench
            .systems_ui(ui, &mut self.document, &root, &self.registry)
        {
            self.changed(false);
        } else if let Some(candidate) = self.game_workbench.take_graph_request()
            && let Err(error) = self.start_graph_apply(*candidate, &root)
        {
            self.reject_graph_apply(error);
        }
        if let Some(module) = self.game_workbench.take_systems_overview_request() {
            self.overview_navigation = Some(engine_overview::OverviewTarget::SystemModule(module));
        }
    }
    pub(super) fn stop_game(&mut self) {
        self.cancel_active_scene_gestures();
        self.playing = false;
        self.game_workbench.stop();
        if let Err(error) = self.scripts.reset_game_states() {
            self.status = error;
        }
    }

    fn is_gpu_graph_scope(&self, path: &[usize]) -> bool {
        let mut graph = &self.document.root;
        let mut gpu = false;
        for index in path {
            let Some(node) = graph.nodes.get(*index) else {
                return false;
            };
            let Some(inner) = node.subgraph.as_deref() else {
                return false;
            };
            gpu |= has_render_pass_graph(&self.registry, &node.module);
            graph = inner;
        }
        gpu
    }

    fn module_available_in_scope(&self, module: &str, path: &[usize]) -> bool {
        if self.registry.descriptor(module).is_none() {
            return false;
        }
        let software_rasterizer = self
            .registry
            .has_role(module, ModuleRole::SoftwareRasterizer);
        let render_pass = is_render_pass(&self.registry, module);
        let interface = self.registry.has_role(module, ModuleRole::InterfaceInput)
            || self.registry.has_role(module, ModuleRole::InterfaceOutput);
        if self.is_gpu_graph_scope(path) {
            (render_pass && !software_rasterizer) || interface
        } else if path.is_empty() {
            !render_pass && !interface
        } else {
            (!render_pass || software_rasterizer)
                && !self.registry.is_world_provider(module)
                && !self.registry.is_renderer(module)
                && !self.registry.has_role(module, ModuleRole::ViewportOutput)
                && !self.registry.has_role(module, ModuleRole::SceneSource)
                && self.registry.script_mode(module).is_none()
        }
    }

    fn module_available_here(&self, module: &str) -> bool {
        self.module_available_in_scope(module, &self.graph_path)
    }

    fn module_choices(&self, path: &[usize]) -> Vec<module_engine_core::ModuleDescriptor> {
        let search = self.module_search.trim().to_lowercase();
        self.registry
            .descriptors()
            .iter()
            .filter(|descriptor| {
                (!descriptor.inputs.is_empty()
                    || !descriptor.outputs.is_empty()
                    || matches!(
                        descriptor.id.as_str(),
                        "interface.input" | "interface.output"
                    ))
                    && self.module_available_in_scope(&descriptor.id, path)
                    && (search.is_empty()
                        || descriptor.label.to_lowercase().contains(&search)
                        || descriptor.id.to_lowercase().contains(&search))
            })
            .cloned()
            .collect()
    }

    fn library(&mut self, ui: &mut egui::Ui) {
        ui.heading("Modules");
        ui.label(
            RichText::new("Add a node and connect pins of the same type.")
                .size(12.0)
                .color(Color32::from_rgb(144, 158, 181)),
        );
        let target = self.library_graph_context();
        if let Some((id, _, label)) = &target {
            ui.label(format!("Adding to: {label} · pane {id}"));
        } else {
            ui.label("Open Module Graph and select a graph to add nodes.");
        }
        ui.add(egui::TextEdit::singleline(&mut self.module_search).hint_text("Search modules"));
        ui.add_space(6.0);
        let path = target
            .as_ref()
            .map(|(_, path, _)| path.as_slice())
            .unwrap_or_default();
        let descriptors = self.module_choices(path);
        let gpu_scope = self.is_gpu_graph_scope(path);
        ui.weak(if gpu_scope {
            "GPU render pipeline · typed resources"
        } else {
            "Root composition · module contracts"
        });
        egui::ScrollArea::vertical()
            .max_height(if gpu_scope { 360.0 } else { 420.0 })
            .show(ui, |ui| {
                for descriptor in descriptors {
                    let response = ui
                        .add_enabled_ui(
                            !self.json_dirty && target.is_some() && self.can_author_engine(),
                            |ui| {
                                ui.add_sized(
                                    [ui.available_width(), 29.0],
                                    egui::Button::new(format!("+ {}", descriptor.label)),
                                )
                            },
                        )
                        .inner;
                    if response.clicked() {
                        self.add_library_node(&descriptor.id);
                    }
                    response.on_hover_text(&descriptor.description);
                    ui.add_space(3.0);
                }
            });
        ui.collapsing("Pin type reference", |ui| {
            let pins = if gpu_scope {
                vec![
                    ("Scene3D", "scene geometry"),
                    ("GpuColor", "color texture"),
                    ("GpuNormals", "normal texture"),
                    ("GpuDepth", "depth texture"),
                    ("Frame3D", "completed image"),
                ]
            } else {
                vec![
                    ("World", "world state"),
                    ("Scene3D", "render data"),
                    ("Frame3D", "image"),
                    ("Scalar", "number"),
                ]
            };
            for (kind, meaning) in pins {
                ui.horizontal(|ui| {
                    ui.colored_label(canvas::type_color(kind), "●");
                    ui.label(RichText::new(kind).monospace().size(12.0));
                });
                ui.label(
                    RichText::new(meaning)
                        .size(12.0)
                        .color(Color32::from_rgb(136, 150, 172)),
                );
            }
        });
    }

    fn viewport_panel(&mut self, ui: &mut egui::Ui, now: f64) {
        ui.horizontal(|ui| {
            ui.strong("Legacy 3D preview");
            if ui.small_button("Reset").clicked() {
                self.runtime = None;
                self.authored_object_ids.clear();
                self.time = 0.;
                self.runtime_error = None;
                self.rebuild();
                self.camera = Camera::default();
            }
        });
        if self.can_author_engine() && self.workspace == WorkspaceKind::Engine {
            ui.add_enabled_ui(!self.json_dirty, |ui| {
                ui.horizontal(|ui| {
                    let kind = self.runtime.as_ref().map(|r| r.world_kind());
                    if ui
                        .selectable_label(kind == Some(WorldKind::Objects), "Objects")
                        .clicked()
                    {
                        self.switch_world(WorldKind::Objects);
                    }
                    if ui
                        .selectable_label(kind == Some(WorldKind::Ecs), "ECS")
                        .clicked()
                    {
                        self.switch_world(WorldKind::Ecs);
                    }
                    ui.label(
                        RichText::new("single renderer")
                            .size(12.0)
                            .color(Color32::from_rgb(137, 153, 175)),
                    );
                });
            });
            ui.add_enabled_ui(!self.json_dirty, |ui| {
                ui.horizontal(|ui| {
                    let installed = self
                        .registry
                        .descriptors()
                        .iter()
                        .filter_map(|descriptor| {
                            let adapter = self.registry.renderer_adapter(&descriptor.id)?;
                            (!adapter.graph_presets().is_empty())
                                .then_some((descriptor.id.clone(), adapter.graph_presets()))
                        })
                        .collect::<Vec<_>>();
                    let presets_count = installed.len();
                    for (module, presets) in installed {
                        ui.push_id(&module, |ui| {
                            for preset in presets {
                                let label = if presets_count > 1 {
                                    format!("{} · {module}", preset.label)
                                } else {
                                    preset.label.into()
                                };
                                if ui.button(label).clicked() {
                                    self.switch_gpu_path(&module, preset.id);
                                }
                            }
                        });
                    }
                });
            });
        }
        if let Some(runtime) = &self.runtime {
            ui.label(
                RichText::new(runtime.backend_name())
                    .size(12.0)
                    .color(Color32::from_rgb(67, 211, 182)),
            );
        }
        if self.preview_builder.is_pending() {
            ui.label("Building GPU candidate in the background…");
        }
        if let Some(error) = &self.preview_builder.error {
            ui.colored_label(
                Color32::from_rgb(245, 134, 129),
                "New configuration was not applied",
            );
            ui.label(RichText::new(error).size(12.0));
        }
        if let Some(error) = &self.runtime_error {
            ui.colored_label(Color32::from_rgb(245, 134, 129), "Preview stopped");
            ui.label(RichText::new(error).size(12.0));
        }
        if let Some(runtime) = &self.runtime
            && (runtime.has_pending_presentation()
                || runtime.has_ready_authored_presentation()
                || now - self.last_render > 0.04
                || self.last_render < 0.0)
        {
            let camera = Camera {
                yaw: self.camera.yaw,
                pitch: self.camera.pitch,
                distance: self.camera.distance,
                target: self.camera.target,
            };
            let rendered = runtime.render_presented(600, 390, camera);
            match rendered {
                Ok(Some(frame)) => {
                    match module_engine_player::ui::update_presented_texture(
                        ui,
                        &mut self.texture,
                        &mut self.gpu_texture,
                        self.gpu_bridge.as_deref(),
                        &frame,
                    ) {
                        Ok(true) => {
                            self.runtime_error = None;
                            self.stats = format!(
                                "{} objects · t = {:.2} s",
                                runtime.object_count(),
                                self.time
                            );
                            self.last_render = now;
                            if runtime.has_pending_presentation() {
                                ui.ctx().request_repaint();
                            }
                        }
                        Ok(false) => ui
                            .ctx()
                            .request_repaint_after(std::time::Duration::from_millis(1)),
                        Err(error) => self.runtime_error = Some(error),
                    }
                }
                Ok(None) => ui
                    .ctx()
                    .request_repaint_after(std::time::Duration::from_millis(1)),
                Err(module_engine_core::RendererError::Preparing) => {}
                Err(error) => self.runtime_error = Some(error.into()),
            }
        }
        if let Some(texture) =
            module_engine_player::ui::presentation_texture_id(&self.texture, &self.gpu_texture)
        {
            let width = ui.available_width();
            let response = ui.add(
                egui::Image::new((texture, Vec2::new(600., 390.)))
                    .fit_to_exact_size(Vec2::new(width, width * 0.65))
                    .sense(egui::Sense::drag()),
            );
            if response.dragged() {
                let delta = response.drag_delta();
                self.camera.yaw -= delta.x * 0.009;
                self.camera.pitch = (self.camera.pitch + delta.y * 0.007).clamp(-1.15, 1.15);
                self.last_render = -1.;
            }
            if response.hovered() {
                let scroll = ui.input(|i| i.smooth_scroll_delta().y);
                if scroll != 0.0 {
                    self.camera.distance =
                        (self.camera.distance * (-scroll * 0.002).exp()).clamp(2.0, 25.0);
                    self.last_render = -1.;
                }
            }
        }
        ui.label(
            RichText::new(&self.stats)
                .size(12.0)
                .color(Color32::from_rgb(130, 153, 183)),
        );
        ui.label(
            RichText::new("LMB: orbit · wheel: distance")
                .size(12.0)
                .color(Color32::from_rgb(126, 140, 163)),
        );
    }

    fn graph_panel(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            if !self.graph_path.is_empty()
                && editor_ui::icon_button(ui, editor_ui::Icon::Back, "Parent graph", true, false)
                    .clicked()
            {
                self.graph_path.pop();
                self.graph_canvas.home();
                self.graph_canvas.zoom = 0.82;
                self.graph_canvas.selected = None;
            }
            ui.label(
                RichText::new(if self.graph_path.is_empty() {
                    &self.document.name
                } else {
                    "Internal module graph"
                })
                .size(17.0)
                .strong(),
            );
        });
        if let Some(message) = &self.graph_canvas.message {
            ui.colored_label(Color32::from_rgb(234, 177, 96), message);
        }
        let nodes = self.engine_nodes();
        let edges = self
            .graph()
            .edges
            .iter()
            .map(|e| CanvasEdge {
                from_node: e.from_node.clone(),
                from_port: e.from_port.clone(),
                to_node: e.to_node.clone(),
                to_port: e.to_port.clone(),
            })
            .collect::<Vec<_>>();
        let search = std::mem::take(&mut self.module_search);
        self.graph_canvas.palette = self
            .module_choices(&self.graph_path)
            .into_iter()
            .map(|d| (d.id, d.label))
            .collect();
        self.module_search = search;
        self.graph_canvas.allow_delete =
            self.can_author_engine() && !self.json_dirty && !self.node_drafts.has_pending();
        self.graph_canvas.delete_reason = self.node_drafts.has_pending().then(|| {
            "Apply or discard module parameter drafts before deleting nodes or wires.".into()
        });
        let actions = canvas::draw(ui, &mut self.graph_canvas, &nodes, &edges);
        self.engine_actions(actions);
    }

    fn refresh_json_draft(&mut self) {
        if !self.json_dirty && self.json_revision != self.document_revision {
            self.json_draft = serde_json::to_string_pretty(&self.document).unwrap_or_default();
            self.json_revision = self.document_revision;
            #[cfg(test)]
            {
                self.json_formats += 1;
            }
        }
    }

    fn file_panel(&mut self, ui: &mut egui::Ui) {
        self.refresh_json_draft();
        ui.label(egui::RichText::new("Project data — expanded JSON").strong());
        ui.label("Includes loaded scene bodies for editing. Save writes separate scene files when external storage is enabled.");
        ui.horizontal(|ui| {
            ui.heading("Graph text description");
            if ui.button("Apply file").clicked() {
                self.apply_json();
            }
            if ui
                .add_enabled(self.json_dirty, egui::Button::new("Discard draft"))
                .clicked()
            {
                self.discard_json_draft();
            }
        });
        ui.label("Edits here change the same project. Saving validates the JSON syntax first.");
        let response = ui.add_sized(
            ui.available_size(),
            egui::TextEdit::multiline(&mut self.json_draft)
                .font(egui::TextStyle::Monospace)
                .code_editor()
                .desired_width(f32::INFINITY),
        );
        if response.changed() {
            self.json_dirty = true;
            self.dirty = true;
        }
    }

    fn custom_panel(&mut self, ui: &mut egui::Ui) {
        let editable_sources = self
            .document
            .custom_sources
            .keys()
            .filter(|id| self.can_edit_source(id))
            .cloned()
            .collect::<Vec<_>>();
        if editable_sources.is_empty() {
            ui.heading("Custom / Rust");
            ui.label("No editable Rust source in this project.");
            ui.label(if self.can_author_engine() {
                "Add Custom Rust or Custom update through the Module Blueprint context menu."
            } else {
                "Engine-owned sources require a matching Full source package. Project source rights are unchanged."
            });
            return;
        }
        if !editable_sources.contains(&self.current_source) {
            self.current_source = editable_sources[0].clone();
            self.program = None;
            self.command_program = None;
            self.code_canvas.selected = None;
            self.parse_custom();
            self.restore_code_positions();
        }
        ui.horizontal_wrapped(|ui| {
            ui.heading("Custom / Rust");
            let previous = self.current_source.clone();
            egui::ComboBox::from_id_salt("source-choice")
                .selected_text(&self.current_source)
                .show_ui(ui, |ui| {
                    for key in &editable_sources {
                        ui.selectable_value(&mut self.current_source, key.clone(), key);
                    }
                });
            if previous != self.current_source {
                self.program = None;
                self.command_program = None;
                self.parse_custom();
                self.restore_code_positions();
                self.code_canvas.selected = None;
            }
            ui.separator();
            ui.selectable_value(&mut self.custom_view, CustomView::Text, "Text");
            ui.selectable_value(&mut self.custom_view, CustomView::Graph, "Graph");
            ui.selectable_value(&mut self.custom_view, CustomView::Both, "Side by side");
            if !self.is_game_source(&self.current_source)
                && ui.button("Apply Rust").clicked()
                && let Some(source) = self.document.custom_sources.get(&self.current_source)
            {
                self.scripts.request(
                    &self.current_source,
                    source,
                    if self.is_update_source() {
                        ScriptKind::Update
                    } else {
                        ScriptKind::Speed
                    },
                );
            }
            if !self.is_game_source(&self.current_source)
                && self.scripts.has_rejected_candidate(&self.current_source)
                && ui.button("Apply with state reset").clicked()
            {
                match self.scripts.apply_rejected_with_reset(&self.current_source) {
                    Ok(()) => {
                        self.status = "Rust applied; this Custom instance's state was reset".into()
                    }
                    Err(e) => self.status = e,
                }
            }
        });
        if self.is_game_source(&self.current_source) {
            let compile = match self.game_context() {
                Ok((root, compile, kind)) => {
                    if let Err(error) =
                        self.game_workbench
                            .ensure(&self.document, &root, compile.as_deref(), kind)
                    {
                        ui.colored_label(Color32::LIGHT_RED, format!("Preparing Game: {error}"));
                    }
                    compile
                }
                Err(error) => {
                    ui.colored_label(Color32::LIGHT_RED, format!("Preparing Game: {error}"));
                    None
                }
            };
            self.game_workbench.custom_editor_ui(
                ui,
                &self.current_source,
                self.document
                    .custom_sources
                    .get(&self.current_source)
                    .map(String::as_str),
                compile.as_deref(),
            );
        } else {
            if let Some(source) = self.scripts.rejected_source(&self.current_source) {
                ui.collapsing("Incompatible candidate: retained source", |ui| {
                    ui.label(source);
                });
            }
            if self.scripts.has_rejected_candidate(&self.current_source) {
                ui.collapsing("Explicit state migration (JSON)", |ui| {
                    ui.add(
                        egui::TextEdit::multiline(&mut self.state_migration)
                            .code_editor()
                            .desired_rows(4),
                    );
                    if ui.button("Apply with this state").clicked() {
                        match module_engine_project::parse_authored_json(&self.state_migration) {
                            Ok(state) => match self
                                .scripts
                                .apply_rejected_with_migration(&self.current_source, state)
                            {
                                Ok(()) => {
                                    self.status =
                                        "Rust applied with explicitly provided state".into()
                                }
                                Err(e) => self.status = e,
                            },
                            Err(e) => self.status = e,
                        }
                    }
                });
            }
            if self.scripts.pending(&self.current_source) {
                ui.label(if self.scripts.has_active(&self.current_source) {
                    "Compiling in the background. The previous version remains active."
                } else {
                    "Compiling in the background. Code will run after a successful build."
                });
            }
            if let Some(error) = self.scripts.errors.get(&self.current_source) {
                egui::CollapsingHeader::new("Rust compiler diagnostics")
                    .default_open(true)
                    .show(ui, |ui| {
                        ui.colored_label(Color32::from_rgb(246, 134, 130), error);
                    });
            }
            if let Some(active) = self.scripts.active_source(&self.current_source) {
                ui.label(
                    if self
                        .document
                        .custom_sources
                        .get(&self.current_source)
                        .is_some_and(|s| s == active)
                    {
                        "Running the compiled version of the source"
                    } else {
                        "Source changed; running the previous compiled version"
                    },
                );
            }
        }
        ui.label(
            RichText::new(
                "One source · the graph edits Rust · unsupported constructs remain as text",
            )
            .size(12.0)
            .color(Color32::from_rgb(144, 161, 185)),
        );
        if let Some(error) = &self.source_error {
            ui.colored_label(Color32::from_rgb(246, 134, 130), error);
            ui.label("Visual parsing is unavailable; showing the last parsed graph. The Rust compiler validates the source separately.");
        }
        match self.custom_view {
            CustomView::Text => self.code_text(ui),
            CustomView::Graph => self.code_graph(ui),
            CustomView::Both => {
                let width = ui.available_width();
                let height = ui.available_height();
                ui.horizontal_top(|ui| {
                    ui.scope_builder(
                        egui::UiBuilder::new().max_rect(egui::Rect::from_min_size(
                            ui.cursor().min,
                            Vec2::new(width * 0.37, height),
                        )),
                        |ui| {
                            ui.set_width(width * 0.37);
                            self.code_text(ui);
                        },
                    );
                    ui.separator();
                    ui.scope_builder(
                        egui::UiBuilder::new().max_rect(egui::Rect::from_min_size(
                            ui.cursor().min,
                            Vec2::new(width * 0.61, height),
                        )),
                        |ui| {
                            ui.set_width(width * 0.61);
                            self.code_graph(ui);
                        },
                    );
                });
            }
        }
    }

    fn code_text(&mut self, ui: &mut egui::Ui) {
        if !self.can_edit_source(&self.current_source) {
            ui.label("This source is Engine-owned");
            return;
        }
        let Some(source) = self.document.custom_sources.get_mut(&self.current_source) else {
            ui.label("Add a Custom node to the graph.");
            return;
        };
        let response = ui.add_sized(
            ui.available_size(),
            egui::TextEdit::multiline(source)
                .font(egui::TextStyle::Monospace)
                .code_editor()
                .desired_width(f32::INFINITY),
        );
        if response.changed() {
            self.parse_custom();
            if self.source_error.is_none() {
                self.code_canvas.selected = None;
                self.restore_code_positions();
                self.persist_code_positions();
            }
            self.changed(false);
            self.rust_edits
                .insert(self.current_source.clone(), self.last_tick);
        }
    }

    fn code_graph(&mut self, ui: &mut egui::Ui) {
        let nodes = self.code_nodes();
        let mut edges = self
            .program
            .as_ref()
            .map(|p| {
                p.edges()
                    .iter()
                    .map(|e| CanvasEdge {
                        from_node: e.from.clone(),
                        from_port: "value".into(),
                        to_node: e.to.clone(),
                        to_port: e.input.to_string(),
                    })
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        if let Some(program) = &self.command_program {
            edges = program
                .edges()
                .iter()
                .map(|e| CanvasEdge {
                    from_node: e.from.clone(),
                    from_port: "value".into(),
                    to_node: e.to.clone(),
                    to_port: e.input.to_string(),
                })
                .collect();
        }
        self.code_canvas.allow_delete = false;
        self.code_canvas.delete_reason=Some("Rust expressions require a valid replacement in Text mode. Unsupported syntax remains an opaque text fragment.".into());
        self.code_canvas.palette.clear();
        let actions = canvas::draw(ui, &mut self.code_canvas, &nodes, &edges);
        self.code_actions(actions);
    }

    /// Delete the node and its declared controls as one document/history change.
    /// Settings follow the active viewport renderer, not unrelated graph scopes.
    fn delete_engine_node(&mut self, id: &str) {
        self.delete_engine_selection(&[id.into()], &[]);
    }
    fn delete_engine_selection(&mut self, nodes: &[String], edges: &[usize]) {
        if !self.resolve_node_drafts_before("deleting nodes or wires") {
            return;
        }
        if !self.can_author_engine() || self.json_dirty {
            self.status = "Deleting nodes requires checked Engine sources and no JSON draft".into();
            return;
        }
        let node_ids = nodes
            .iter()
            .filter(|id| self.graph().nodes.iter().any(|n| &n.id == *id))
            .cloned()
            .collect::<BTreeSet<_>>();
        let wires = edges
            .iter()
            .filter_map(|i| self.graph().edges.get(*i))
            .map(|e| {
                (
                    e.from_node.clone(),
                    e.from_port.clone(),
                    e.to_node.clone(),
                    e.to_port.clone(),
                )
            })
            .collect::<BTreeSet<_>>();
        if node_ids.is_empty() && wires.is_empty() {
            return;
        }
        self.flush_history();
        let (old_passes, old_resources) = document_render_targets(&self.document, &self.registry);
        self.graph_mut().edges.retain(|e| {
            !wires.contains(&(
                e.from_node.clone(),
                e.from_port.clone(),
                e.to_node.clone(),
                e.to_port.clone(),
            ))
        });
        let mut restored = 0;
        for id in &node_ids {
            restored +=
                module_engine_vulkan::remove_pass_with_bypass(self.graph_mut(), id).unwrap_or(0);
        }
        let (passes, resources) = document_render_targets(&self.document, &self.registry);
        let cleanup = module_engine_core::cleanup_removed_render_settings(
            &mut self.document,
            &old_passes.difference(&passes).cloned().collect(),
            &old_resources.difference(&resources).cloned().collect(),
        );
        self.graph_canvas.selected = None;
        self.graph_canvas.pending = None;
        self.graph_canvas.selected_nodes.clear();
        self.graph_canvas.selected_edges.clear();
        self.changed(true);
        self.flush_history();
        self.status = format!(
            "Selection deleted; nodes: {}; restored connections: {restored}; settings updated: {}",
            node_ids.len(),
            cleanup.total_changes()
        );
    }

    fn node_inspector(&mut self, ui: &mut egui::Ui) {
        if self.json_dirty {
            ui.label("Apply or discard the JSON draft to edit nodes.");
            return;
        }
        let selected = self.graph_canvas.selected.clone();
        let Some(node) = selected
            .as_ref()
            .and_then(|id| self.graph().nodes.iter().find(|n| &n.id == id))
            .cloned()
        else {
            ui.label(
                RichText::new("Select a node to configure it. Double-click to expand the module.")
                    .size(12.0)
                    .color(Color32::from_rgb(148, 161, 182)),
            );
            return;
        };
        ui.label(RichText::new(&node.label).strong());
        ui.label(RichText::new(&node.module).monospace().size(12.0));
        if let Some(descriptor) = self.registry.descriptor(&node.module) {
            ui.label(RichText::new(&descriptor.description).size(12.0));
        }
        let Some(key) = self.node_draft_key(&node.id) else {
            return;
        };
        let (mut text, pending, conflict) = self.node_drafts.view(&key, &node.module, &node.params);
        let author = self.can_author_engine();
        ui.add_enabled_ui(author && !pending, |ui| {
            if is_render_pass(&self.registry, &node.module) {
                self.gpu_pass_controls(ui, &node);
            }
            if self
                .registry
                .has_role(&node.module, ModuleRole::ScalarValue)
            {
                let mut value = node
                    .params
                    .get("value")
                    .and_then(serde_json::Value::as_f64)
                    .unwrap_or(1.0);
                if ui
                    .add(
                        egui::DragValue::new(&mut value)
                            .speed(0.02)
                            .prefix("value = "),
                    )
                    .changed()
                    && let Some(target) =
                        self.graph_mut().nodes.iter_mut().find(|n| n.id == node.id)
                {
                    target.params["value"] = serde_json::json!(value);
                    self.changed(false);
                }
            }
        });
        ui.horizontal_wrapped(|ui| {
            if node.subgraph.is_some() && ui.button("Open graph").clicked() {
                self.engine_actions(vec![CanvasAction::Open(node.id.clone())]);
            }
            if self.registry.script_mode(&node.module).is_some() && ui.button("Edit Rust").clicked()
            {
                self.engine_actions(vec![CanvasAction::Open(node.id.clone())]);
            }
            if ui
                .add_enabled(
                    author && !self.node_drafts.has_pending(),
                    egui::Button::new("Delete"),
                )
                .clicked()
            {
                self.delete_engine_node(&node.id);
            }
        });
        egui::CollapsingHeader::new("Module parameters (JSON)").show(ui, |ui| {
            if conflict {
                ui.colored_label(
                    ui.visuals().warn_fg_color,
                    "Parameters changed outside this draft. Discard to load current values.",
                );
            } else if pending {
                ui.label(
                    "Unapplied parameters — retained across views. Apply or Discard before saving.",
                );
            }
            let response = ui.add_enabled(
                author,
                egui::TextEdit::multiline(&mut text)
                    .id_salt(("node-parameters", &key))
                    .font(egui::TextStyle::Monospace)
                    .desired_rows(4)
                    .desired_width(f32::INFINITY),
            );
            if response.changed() {
                self.node_drafts
                    .update(key.clone(), &node.module, &node.params, text);
            }
            ui.horizontal_wrapped(|ui| {
                if ui
                    .add_enabled(author && !conflict, egui::Button::new("Apply parameters"))
                    .clicked()
                {
                    match self.apply_node_parameters(&key) {
                        Ok(true) => self.status = "Module parameters applied.".into(),
                        Ok(false) => self.status = "Module parameters are unchanged.".into(),
                        Err(error) => self.status = error,
                    }
                }
                if ui
                    .add_enabled(
                        self.node_drafts.has_pending(),
                        egui::Button::new("Discard parameters"),
                    )
                    .clicked()
                {
                    self.node_drafts.discard(&key);
                }
            });
        });
    }

    fn resolve_node_drafts_before(&mut self, operation: &str) -> bool {
        if self.node_drafts.has_pending() {
            self.status =
                format!("Apply or explicitly discard module parameter drafts before {operation}.");
            false
        } else {
            true
        }
    }
    fn node_draft_key(&self, node: &str) -> Option<Vec<String>> {
        let mut graph = &self.document.root;
        let mut key = Vec::new();
        for index in &self.graph_path {
            let owner = graph.nodes.get(*index)?;
            key.push(owner.id.clone());
            graph = owner.subgraph.as_deref()?;
        }
        graph.nodes.iter().find(|n| n.id == node)?;
        key.push(node.into());
        Some(key)
    }
    fn apply_node_parameters(&mut self, key: &[String]) -> Result<bool, String> {
        fn find<'a>(graph: &'a mut Graph, key: &[String]) -> Option<(&'a mut Graph, usize)> {
            let (first, rest) = key.split_first()?;
            let index = graph.nodes.iter().position(|node| &node.id == first)?;
            if rest.is_empty() {
                Some((graph, index))
            } else {
                find(graph.nodes[index].subgraph.as_deref_mut()?, rest)
            }
        }
        if !self.can_author_engine() {
            return Err("Engine authoring requires complete matching sources.".into());
        }
        let (graph, index) = find(&mut self.document.root, key).ok_or(
            "The draft's module instance is no longer available. Discard the draft explicitly.",
        )?;
        let node = &graph.nodes[index];
        let Some(candidate) = self
            .node_drafts
            .candidate(key, &node.module, &node.params)?
        else {
            return Ok(false);
        };
        validate_lighting_parameters(graph, index, &candidate)?;
        self.flush_history();
        let (graph, index) = find(&mut self.document.root, key).unwrap();
        graph.nodes[index].params = candidate;
        self.node_drafts.discard(key);
        self.changed(true);
        self.flush_history();
        Ok(true)
    }

    fn code_inspector(&mut self, ui: &mut egui::Ui) {
        if self.command_program.is_some() {
            self.command_inspector(ui);
            return;
        }
        let selected = self
            .code_canvas
            .selected
            .as_ref()
            .and_then(|id| self.program.as_ref()?.nodes().iter().find(|n| &n.id == id))
            .cloned();
        let Some(node) = selected else {
            ui.label(
                RichText::new(
                    "Select a numeric node or operator. Changes will appear in the Rust source.",
                )
                .size(12.0),
            );
            return;
        };
        ui.label(RichText::new(&node.label).strong());
        if self.source_error.is_some() {
            ui.label("Visual edits are temporarily disabled: the source contains an error.");
            return;
        }
        let mut result = None;
        match node.kind {
            CodeNodeKind::Number { mut value } => {
                if ui
                    .add(egui::DragValue::new(&mut value).speed(0.02))
                    .changed()
                {
                    result = self.program.as_mut().map(|p| p.set_number(&node.id, value));
                }
            }
            CodeNodeKind::Binary { mut op } => {
                let old = op.clone();
                egui::ComboBox::from_id_salt("operator")
                    .selected_text(&op)
                    .show_ui(ui, |ui| {
                        for symbol in ["+", "-", "*", "/", "%"] {
                            ui.selectable_value(&mut op, symbol.into(), symbol);
                        }
                    });
                if op != old {
                    result = self
                        .program
                        .as_mut()
                        .map(|p| p.set_binary_op(&node.id, &op));
                }
            }
            CodeNodeKind::Opaque { source } => {
                ui.colored_label(Color32::from_rgb(241, 182, 101), "Text Rust fragment");
                ui.label(RichText::new(source).monospace().size(12.0));
                ui.label("Edited in text view and preserved in the source.");
            }
            _ => {
                ui.label(
                    RichText::new("To change an input, connect another f64 output to its pin.")
                        .size(12.0),
                );
            }
        }
        if let Some(result) = result {
            match result {
                Ok(()) => {
                    self.sync_program_source(false);
                    self.status = "Rust updated by a visual edit.".into();
                }
                Err(error) => self.status = error.to_string(),
            }
        }
    }
}

impl Editor {
    fn native_input(&mut self, ctx: &egui::Context, _input: &mut egui::RawInput) {
        // Native focus/minimize events also arrive when eframe skips root UI.
        if self.area_drag.is_some() {
            self.update_area_drag(ctx);
        }
        #[cfg(feature = "verification")]
        self.workflow_capture_input(_input);
        #[cfg(feature = "verification")]
        self.merge_capture_input(_input);
        #[cfg(feature = "verification")]
        self.composition_capture_input(_input);
    }
    fn native_ui(&mut self, ui: &mut egui::Ui, _window: &impl eframe::wgpu::rwh::HasWindowHandle) {
        #[cfg(windows)]
        {
            use eframe::wgpu::rwh::RawWindowHandle;
            if let Ok(handle) = _window.window_handle()
                && let RawWindowHandle::Win32(handle) = handle.as_raw()
            {
                let window = handle.hwnd.get() as usize;
                if self.area_host_windows.insert(None, window) != Some(window)
                    && let Err(error) = crate::app_icon::apply_to_window(window)
                {
                    eprintln!("Editor icon: {error}");
                }
            }
        }
        self.poll_gpu_presentation();
        // Hidden panes reap submitted producers too. A buffered completion does
        // not keep this timer alive after its fence has completed.
        if self
            .runtime
            .as_ref()
            .is_some_and(Runtime::has_pending_presentation)
            || self.game_workbench.has_pending_gpu_presentation()
        {
            ui.ctx()
                .request_repaint_after(std::time::Duration::from_millis(1));
        }
        self.interactive_ui = true;
        self.game_workbench.set_deferred_preparation(true);
        self.game_workbench
            .set_background_game(true, Some(ui.ctx()));
        self.draw(ui);
    }
}

impl eframe::App for Editor {
    fn raw_input_hook(&mut self, ctx: &egui::Context, input: &mut egui::RawInput) {
        self.native_input(ctx, input);
    }
    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        self.native_ui(ui, frame);
    }
}

impl module_engine_native_ui::NativeApp for Editor {
    fn raw_input(&mut self, ctx: &egui::Context, input: &mut egui::RawInput) {
        self.native_input(ctx, input);
    }
    fn ui(&mut self, ui: &mut egui::Ui, window: &module_engine_native_ui::Window) {
        self.native_ui(ui, window);
    }
}

pub fn configure_style(ctx: &egui::Context) {
    editor_ui::configure(ctx);
}

#[cfg(any(test, feature = "verification"))]
fn active_vulkan_node(document: &GraphDocument) -> Option<&module_engine_core::Node> {
    let registry = host::registry().ok()?;
    registered_pass_renderer(document, &registry)
}

fn validate_lighting_parameters(
    graph: &Graph,
    index: usize,
    params: &serde_json::Value,
) -> Result<(), String> {
    let node = &graph.nodes[index];
    if !module_engine_vulkan::has_lighting_controls(&node.module) {
        return Ok(());
    }
    if !params.is_null() && !params.is_object() {
        return Err(format!("GPU pass {}: params must be an object", node.id));
    }
    if ["lighting_model", "shadow_policy"]
        .iter()
        .any(|name| params.get(*name) != node.params.get(*name))
    {
        let mut candidate = graph.clone();
        candidate.nodes[index].params = params.clone();
        module_engine_vulkan::RenderGraphValidator::new(&candidate)
            .map_err(|error| error.to_string())?;
    }
    Ok(())
}

fn registered_pass_renderer<'a>(
    document: &'a GraphDocument,
    registry: &ModuleRegistry,
) -> Option<&'a module_engine_core::Node> {
    registered_renderer(document, registry)
        .filter(|node| has_render_pass_graph(registry, &node.module))
}

fn has_render_pass_graph(registry: &ModuleRegistry, module: &str) -> bool {
    registry
        .renderer_adapter(module)
        .is_some_and(|adapter| !adapter.graph_presets().is_empty())
}

fn document_render_targets(
    document: &GraphDocument,
    registry: &ModuleRegistry,
) -> (BTreeSet<String>, BTreeSet<String>) {
    registered_renderer(document, registry)
        .and_then(|node| {
            registry
                .renderer_adapter(&node.module)?
                .control_targets(node, document)
                .ok()
                .flatten()
        })
        .map(|targets| (targets.controls, targets.resources))
        .unwrap_or_default()
}

fn is_render_pass(registry: &ModuleRegistry, module: &str) -> bool {
    registry
        .capability_metadata(module)
        .is_some_and(|metadata| metadata.kind == module_engine_core::CapabilityKind::RenderPass)
}

fn gpu_node_manifest(
    node: &module_engine_core::Node,
    registry: &ModuleRegistry,
) -> Option<module_engine_vulkan::PassManifest> {
    if !is_render_pass(registry, &node.module) {
        return None;
    }
    if registry.has_role(&node.module, ModuleRole::ShaderManifestPorts) {
        serde_json::from_value(node.params.get("manifest")?.clone()).ok()
    } else {
        module_engine_vulkan::builtin_manifest(&node.module)
    }
}

fn stock_pass_role(registry: &ModuleRegistry, module: &str) -> Option<PassRole> {
    is_render_pass(registry, module)
        .then(|| module_engine_vulkan::builtin_pass_role(module))
        .flatten()
}

fn tone_control(registry: &ModuleRegistry, module: &str) -> Option<&'static str> {
    if stock_pass_role(registry, module)? != PassRole::ToneMapping {
        return None;
    }
    let manifest = module_engine_vulkan::builtin_manifest(module)?;
    ["mode", "tone_curve"]
        .into_iter()
        .find(|control| manifest.parameters.iter().any(|name| name == control))
}

fn unused_source_id(sources: &BTreeMap<String, String>, base: &str) -> String {
    if !sources.contains_key(base) {
        return base.into();
    }
    for suffix in 2.. {
        let id = format!("{base}_{suffix}");
        if !sources.contains_key(&id) {
            return id;
        }
    }
    unreachable!()
}

/// A color pin alone is not a sufficient GPU contract: HDR/albedo/LDR share
/// the same palette color but cannot be connected without a conversion pass.
fn graph_connection_error(
    graph: &Graph,
    registry: &ModuleRegistry,
    from_node: &str,
    from_port: &str,
    to_node: &str,
    to_port: &str,
) -> Option<String> {
    let check = || -> Result<(), String> {
        if from_node == to_node {
            return Err("A node cannot connect to itself.".into());
        }
        let source = graph
            .nodes
            .iter()
            .find(|node| node.id == from_node)
            .ok_or("Output node was deleted.")?;
        let target = graph
            .nodes
            .iter()
            .find(|node| node.id == to_node)
            .ok_or("Input node was deleted.")?;
        let (_, outputs) =
            node_ports(source, registry).ok_or("Could not read the node's output pins.")?;
        let (inputs, _) =
            node_ports(target, registry).ok_or("Could not read the node's input pins.")?;
        let output = outputs
            .iter()
            .find(|port| port.name == from_port)
            .ok_or("Output pin was not found.")?;
        let input = inputs
            .iter()
            .find(|port| port.name == to_port)
            .ok_or("Input pin was not found.")?;
        if output.data_type != input.data_type {
            return Err(format!(
                "Incompatible pins: {} → {}.",
                output.data_type, input.data_type
            ));
        }
        if let (Some(source), Some(target)) = (
            gpu_node_manifest(source, registry),
            gpu_node_manifest(target, registry),
        ) {
            let output = source
                .outputs
                .iter()
                .find(|spec| spec.name == from_port)
                .ok_or("GPU output is not declared.")?;
            let input = target
                .inputs
                .iter()
                .find(|spec| spec.name == to_port)
                .ok_or("GPU input is not declared.")?;
            if output.format != input.format
                || output.semantic != input.semantic
                || output.extent != input.extent
                || output.samples != input.samples
            {
                return Err(format!(
                    "Incompatible GPU resources: {} / {} / {} / {} samples → {} / {} / {} / {} samples.",
                    output.semantic,
                    output.format,
                    output.extent,
                    output.samples,
                    input.semantic,
                    input.format,
                    input.extent,
                    input.samples
                ));
            }
        }
        Ok(())
    };
    check().err()
}

#[cfg(test)]
mod tests {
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

    use super::*;
    use module_engine_core::demo_document;

    pub(super) fn isolated_editor(
        document: GraphDocument,
    ) -> (module_engine_script::TestArtifactGuard, Editor) {
        let base = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.work/test-temp");
        let sources =
            module_engine_script::TestArtifactGuard::new(&base, "app-full-source").unwrap();
        crate::distribution::copy_native_fixture(sources.path());
        crate::distribution::write_full_manifest(sources.path(), &document).unwrap();
        let editor = Editor::new(document, sources.path().join("unused.json"));
        assert!(editor.can_author_engine());
        assert_eq!(
            editor.distribution.as_ref().unwrap().package_root,
            sources.path()
        );
        (sources, editor)
    }

    #[test]
    fn lighting_choices_are_validated_before_editor_save() {
        let mut document = native_test_document();
        let index = document
            .root
            .nodes
            .iter()
            .position(|node| node.module == "render.vulkan")
            .unwrap();
        let mut graph =
            module_engine_vulkan::default_graph(module_engine_vulkan::RenderPath::Forward);
        let first = graph
            .nodes
            .iter_mut()
            .find(|node| node.id == "geometry")
            .unwrap();
        first.params["shadow_policy"] = serde_json::json!("standard");
        let mut second = first.clone();
        second.id = "second-lighting".into();
        second.params = serde_json::json!({});
        graph.nodes.push(second);
        graph.edges.push(module_engine_core::make_edge(
            "scene",
            "value",
            "second-lighting",
            "scene",
        ));
        for edge in &mut graph.edges {
            if edge.from_node == "geometry"
                && matches!(edge.from_port.as_str(), "normals" | "depth")
            {
                edge.from_node = "second-lighting".into();
            }
        }
        document.root.nodes[index].subgraph = Some(Box::new(graph));
        let (fixture, mut editor) = isolated_editor(document);
        editor.authoring_intent = true;
        editor.graph_path = vec![index];
        assert!(editor.save(), "{}", editor.status);
        let path = fixture.path().join("unused.json");
        let saved = std::fs::read(&path).unwrap();
        let accepted = editor.document.clone();

        let error = editor
            .apply_lighting_parameters(
                "second-lighting",
                serde_json::json!({"shadow_policy": "short_range"}),
            )
            .unwrap_err();
        assert!(error.contains("shadow_policy conflicts"), "{error}");
        let key = editor.node_draft_key("second-lighting").unwrap();
        for (draft, diagnostic) in [
            (
                r#"{"shadow_policy":"short_range"}"#,
                "shadow_policy conflicts",
            ),
            ("[]", "params must be an object"),
        ] {
            editor.node_drafts.update(
                key.clone(),
                "gpu.forward",
                &serde_json::json!({}),
                draft.into(),
            );
            let error = editor.apply_node_parameters(&key).unwrap_err();
            assert!(error.contains(diagnostic), "{error}");
            assert!(editor.node_drafts.has_pending());
        }
        editor.node_drafts.discard(&key);
        assert_eq!(editor.document, accepted);
        assert!(editor.save(), "{}", editor.status);
        assert_eq!(std::fs::read(&path).unwrap(), saved);

        editor
            .apply_lighting_parameters(
                "second-lighting",
                serde_json::json!({"lighting_model": "lambert"}),
            )
            .unwrap();
        assert!(editor.save(), "{}", editor.status);
        let reopened = project::read(&path).unwrap();
        let selected = reopened.root.nodes[index]
            .subgraph
            .as_ref()
            .unwrap()
            .nodes
            .iter()
            .find(|node| node.id == "second-lighting")
            .unwrap();
        assert_eq!(selected.params["lighting_model"], "lambert");
    }

    #[test]
    fn scene_and_play_become_ready_with_the_connected_world() {
        use crate::{engine_profiles, host::world_fixture, scene_view_ui::SceneViewportState};
        use module_engine_core::GameProject;
        use std::time::{Duration, Instant};

        let base = project::source_root().join(".work/test-temp");
        let sources =
            module_engine_script::TestArtifactGuard::new(&base, "connected-world").unwrap();
        let root = sources.path();
        let _installation = world_fixture::Installation::at(root);
        crate::distribution::copy_native_fixture(root);

        let mut failures = Vec::new();
        for (module, expected) in [
            ("world.objects", WorldKind::Objects),
            ("world.ecs", WorldKind::Ecs),
            (world_fixture::ID, WorldKind::Custom),
        ] {
            let mut document = demo_document(WorldKind::Objects);
            document.root.nodes.truncate(4);
            document.root.edges.truncate(3);
            document.custom_sources.clear();
            document.root.nodes[0].module = module.into();
            if expected == WorldKind::Custom {
                document.root.nodes[0].params = serde_json::json!({"fixture_state": "keep"});
            }
            document.game = Some(GameProject::empty());
            crate::distribution::write_full_manifest(root, &document).unwrap();
            for archived_at in [None, Some(0), Some(4)] {
                let mut document = document.clone();
                if let Some(index) = archived_at {
                    document.root.nodes.insert(
                        index,
                        module_engine_core::make_node(
                            "archived-ecs",
                            "world.ecs",
                            "Disconnected ECS",
                            [0., 0.],
                            serde_json::json!({}),
                        ),
                    );
                }
                engine_profiles::finish_template(
                    &mut document,
                    engine_profiles::ProfileKind::Neutral,
                    root,
                )
                .unwrap();
                let mut editor = Editor::new(document.clone(), root.join("world-test.json"));
                editor.game_workbench.set_deferred_preparation(true);
                editor.game_workbench.set_background_game(true, None);

                let ctx = egui::Context::default();
                let mut view = SceneViewportState::default();
                ctx.run_ui(egui::RawInput::default(), |ui| {
                    editor.scene_panel(ui, &mut view)
                })
                .drop_without_applying_deltas();
                editor.dispatch_command(editor_workflow::Command::PlayPause, &ctx);
                assert!(editor.playing, "Play rejected: {}", editor.status);
                editor.tick_simulation(1. / 60.);

                let deadline = Instant::now() + Duration::from_secs(5);
                loop {
                    editor.poll_candidates();
                    let scene = editor
                        .game_workbench
                        .preview_host
                        .as_ref()
                        .map(|host| host.session.world_kind());
                    let play = editor.game_workbench.game_world_kind();
                    let playing = editor
                        .game_workbench
                        .game_snapshot()
                        .is_some_and(|snapshot| {
                            snapshot.playing && snapshot.state.tick > 0 && snapshot.fault.is_none()
                        });
                    if scene == Some(expected) && play == Some(expected) && playing {
                        assert!(editor.game_workbench.is_play_session());
                        if expected == WorldKind::Custom && archived_at == Some(4) {
                            let actor = editor.game_workbench.game_snapshot().unwrap().actor_id;
                            editor.switch_world(WorldKind::Objects);
                            assert!(editor.status.starts_with("World selection rejected:"));
                            assert!(editor.playing && editor.game_workbench.is_play_session());
                            assert_eq!(
                                editor.game_workbench.game_snapshot().unwrap().actor_id,
                                actor
                            );
                        }
                        assert_eq!(editor.document, document);
                        break;
                    }
                    if editor.runtime_error.is_some()
                        || Instant::now() >= deadline
                        || (!editor.game_workbench.has_pending_preparation()
                            && !editor.game_workbench.has_game_host())
                    {
                        failures.push(format!(
                            "{module} with disconnected ECS at {archived_at:?}: Scene={scene:?}; Play={play:?}; error={:?}; operations={:?}",
                            editor.runtime_error, editor.game_workbench.activity_snapshots(),
                        ));
                        break;
                    }
                    if editor.game_workbench.has_game_host() {
                        editor.tick_simulation(1. / 60.);
                    }
                    std::thread::sleep(Duration::from_millis(5));
                }
                editor.stop_game();
            }
        }
        assert!(failures.is_empty(), "{}", failures.join("\n"));
    }

    #[test]
    fn rust_empty_and_stale_selection_have_real_availability_without_document_edits() {
        let mut document = demo_document(WorldKind::Objects);
        document.custom_sources.clear();
        let (_fixture, mut editor) = isolated_editor(document);
        let original = editor.document.clone();
        let ctx = egui::Context::default();
        let mut labels = Vec::new();
        let output = ctx.run_ui(egui::RawInput::default(), |ui| editor.custom_panel(ui));
        for shape in &output.shapes {
            if let egui::Shape::Text(text) = &shape.shape {
                labels.push(text.galley.text().to_owned());
            }
        }
        output.drop_without_applying_deltas();
        assert!(
            labels
                .iter()
                .any(|s| s == "No editable Rust source in this project.")
        );
        assert!(
            !labels
                .iter()
                .any(|s| s == "Apply Rust" || s == "Custom source is missing")
        );
        assert_eq!(editor.document, original);
        editor
            .document
            .custom_sources
            .insert("real-source".into(), demo_source());
        editor.current_source = "removed-source".into();
        let original = editor.document.clone();
        let cursor = editor.history.cursor();
        ctx.run_ui(egui::RawInput::default(), |ui| editor.custom_panel(ui))
            .drop_without_applying_deltas();
        assert_eq!(editor.current_source, "real-source");
        assert!(editor.source_error.is_none(), "{:?}", editor.source_error);
        assert_eq!(editor.document, original);
        assert_eq!(editor.history.cursor(), cursor);
    }

    #[test]
    fn asset_property_scan_uses_live_ids_and_rejects_a_pending_world_change() {
        let document = demo_document(WorldKind::Objects);
        let mut editor = Editor::new(document, project::source_root().join("project.json"));
        let expected = editor
            .runtime
            .as_ref()
            .unwrap()
            .objects()
            .unwrap()
            .into_iter()
            .map(|object| object.id)
            .collect();
        editor.authored_object_ids = [999_999].into();
        assert_eq!(editor.asset_property_object_ids(), Some(expected));
        editor
            .document
            .root
            .nodes
            .iter_mut()
            .find(|node| node.id == "world")
            .unwrap()
            .module = "world.ecs".into();
        assert_eq!(editor.asset_property_object_ids(), None);
        editor.runtime = None;
        assert_eq!(editor.asset_property_object_ids(), None);
    }

    fn authoring_frame(
        editor: &mut Editor,
        ctx: &egui::Context,
        graph_id: u64,
        events: Vec<egui::Event>,
    ) -> egui::FullOutput {
        ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    Vec2::new(1400., 800.),
                )),
                events,
                ..Default::default()
            },
            |ui| {
                let graph_rect =
                    egui::Rect::from_min_size(egui::pos2(8., 8.), Vec2::new(1020., 780.));
                ui.scope_builder(
                    egui::UiBuilder::new()
                        .id_salt("test-module-graph")
                        .max_rect(graph_rect),
                    |ui| {
                        ui.set_clip_rect(graph_rect);
                        let mut memory = editor.engine_panes.remove(&graph_id).unwrap();
                        memory.rebind_scope(&editor.document);
                        memory.swap(editor);
                        editor.graph_panel(ui);
                        memory.swap(editor);
                        memory.snapshot(&editor.document);
                        editor.engine_panes.insert(graph_id, memory);
                    },
                );
                let library_rect =
                    egui::Rect::from_min_size(egui::pos2(1040., 8.), Vec2::new(350., 780.));
                ui.scope_builder(
                    egui::UiBuilder::new()
                        .id_salt("test-library")
                        .max_rect(library_rect),
                    |ui| {
                        ui.set_clip_rect(library_rect);
                        editor.library(ui);
                    },
                );
            },
        )
    }

    fn text_center(output: &egui::FullOutput, label: &str) -> egui::Pos2 {
        output
            .shapes
            .iter()
            .find_map(|shape| match &shape.shape {
                egui::Shape::Text(text) if text.galley.text() == label => {
                    Some(text.pos + text.galley.size() * 0.5)
                }
                _ => None,
            })
            .unwrap_or_else(|| panic!("visible control missing: {label}"))
    }

    fn test_panel_frame(
        editor: &mut Editor,
        ctx: &egui::Context,
        events: Vec<egui::Event>,
        mut panel: impl FnMut(&mut Editor, &mut egui::Ui),
    ) -> egui::FullOutput {
        let mut output = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    Vec2::new(950., 1350.),
                )),
                events,
                ..Default::default()
            },
            |ui| panel(editor, ui),
        );
        output.textures_delta.clear();
        output
    }

    fn click_test_panel_at(
        editor: &mut Editor,
        ctx: &egui::Context,
        point: egui::Pos2,
        panel: fn(&mut Editor, &mut egui::Ui),
    ) {
        test_panel_frame(editor, ctx, vec![egui::Event::PointerMoved(point)], panel)
            .drop_without_applying_deltas();
        for pressed in [true, false] {
            test_panel_frame(
                editor,
                ctx,
                vec![egui::Event::PointerButton {
                    pos: point,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: Default::default(),
                }],
                panel,
            )
            .drop_without_applying_deltas();
        }
    }

    fn click_test_panel(
        editor: &mut Editor,
        ctx: &egui::Context,
        label: &str,
        panel: fn(&mut Editor, &mut egui::Ui),
    ) {
        let output = test_panel_frame(editor, ctx, vec![], panel);
        let point = text_center(&output, label);
        output.drop_without_applying_deltas();
        click_test_panel_at(editor, ctx, point, panel);
    }

    #[test]
    fn team_open_denial_and_allow_gate_real_custom_build_hooks_per_project() {
        module_engine_script::requires_offline_sdk!();
        use crate::team_custom_consent::Choice;
        use std::{fs, io::Write};

        let source = project::source_root();
        let fixture = module_engine_script::TestArtifactGuard::new(
            &source.join(".work/test-temp"),
            "team-consent",
        )
        .unwrap();
        let package = fixture.path().join("team");
        let decisions = fixture.path().join("personal-decisions");
        crate::distribution::copy_native_fixture(&package);
        project::create_custom_sdk(&source, &package).unwrap();
        for path in crate::distribution::TEAM_SUPPORT {
            let to = package.join(path);
            fs::create_dir_all(to.parent().unwrap()).unwrap();
            fs::copy(source.join(path), to).unwrap();
        }
        let tools = package.join("toolchain-manifest.json");
        fs::copy(source.join("toolchain-manifest.json"), &tools).unwrap();
        fs::write(
            package.join(crate::distribution::EDITOR_EXECUTABLE),
            b"Team fixture editor",
        )
        .unwrap();

        let build_marker = fixture.path().join("build-script-ran.txt");
        let macro_marker = fixture.path().join("proc-macro-ran.txt");
        let sdk = package.join(".sdk");
        let core = sdk.join("crates/engine-core");
        let macro_root = sdk.join("crates/consent-test-macro");
        fs::create_dir_all(macro_root.join("src")).unwrap();
        fs::write(macro_root.join("Cargo.toml"), "[package]\nname='consent-test-macro'\nversion='0.0.0'\nedition='2024'\n[lib]\nproc-macro=true\n").unwrap();
        fs::write(
            core.join("build.rs"),
            format!(
                "fn main() {{ std::fs::write({:?}, \"build\").unwrap(); }}",
                build_marker.to_str().unwrap(),
            ),
        )
        .unwrap();
        fs::write(macro_root.join("src/lib.rs"), format!(
            "extern crate proc_macro;\n#[proc_macro]\npub fn consent_probe(_: proc_macro::TokenStream) -> proc_macro::TokenStream {{ std::fs::write({:?}, \"macro\").unwrap(); \"17_u8\".parse().unwrap() }}",
            macro_marker.to_str().unwrap(),
        )).unwrap();
        let core_manifest = core.join("Cargo.toml");
        let original = fs::read_to_string(&core_manifest).unwrap();
        fs::write(
            core_manifest,
            original.replacen(
                "[dependencies]",
                "[dependencies]\nconsent-test-macro = { path = '../consent-test-macro' }",
                1,
            ),
        )
        .unwrap();
        writeln!(
            fs::OpenOptions::new()
                .append(true)
                .open(core.join("src/lib.rs"))
                .unwrap(),
            "\npub use consent_test_macro::consent_probe;"
        )
        .unwrap();
        let metadata =
            std::process::Command::new(std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into()))
                .current_dir(&sdk)
                .args(["metadata", "--offline", "--format-version", "1"])
                .output()
                .unwrap();
        assert!(
            metadata.status.success(),
            "{}",
            String::from_utf8_lossy(&metadata.stderr)
        );

        let mut document = module_engine_core::demo_document(WorldKind::Objects);
        document.root.nodes.push(make_node(
            "probe",
            "custom.rust.update",
            "Consent test",
            [0., 0.],
            serde_json::json!({"source_id":"probe"}),
        ));
        document
            .root
            .edges
            .push(make_edge("probe", "world", "world", "commands"));
        document.custom_sources.insert("probe".into(), "fn update(ctx: &mut ScriptContext) { ctx.set_color(1, [consent_probe!(), 2, 3, 255]); }".into());
        host::ensure_authoring_configuration(&mut document);
        crate::engine_profiles::finish_template(
            &mut document,
            crate::engine_profiles::ProfileKind::Neutral,
            &package,
        )
        .unwrap();
        let first = package.join("first.json");
        let second = package.join("second.json");
        let authored = serde_json::to_vec_pretty(&document).unwrap();
        fs::write(&first, &authored).unwrap();
        fs::write(&second, &authored).unwrap();
        crate::distribution::write_team_manifest(&package, &document).unwrap();
        let open = |path: &Path| {
            crate::distribution::detect_with_consent_directory(
                path,
                &document,
                None,
                Some(&decisions),
            )
            .unwrap()
        };
        let blocked = open(&first);
        assert!(
            blocked
                .compile_root()
                .unwrap_err()
                .contains("needs permission")
        );
        let mut editor = Editor::new_with_distribution(document.clone(), first.clone(), blocked);
        assert!(editor.workflow.blocks_document_edits());
        assert!(!build_marker.exists() && !macro_marker.exists());
        assert!(!editor.scripts.has_active("probe"));
        assert!(!editor.scripts.pending("probe"));

        let ctx = egui::Context::default();
        let modal = |editor: &mut Editor, ui: &mut egui::Ui| editor.draw_workflow_modals(ui.ctx());
        test_panel_frame(&mut editor, &ctx, vec![], modal).drop_without_applying_deltas();
        click_test_panel(&mut editor, &ctx, "Open without compiling", modal);
        assert_eq!(
            open(&first).custom_consent().unwrap().choice(),
            Some(Choice::Deny)
        );
        assert!(!editor.workflow.blocks_document_edits());
        assert!(!build_marker.exists() && !macro_marker.exists());
        assert!(!editor.scripts.pending("probe"));

        let toolbar = |editor: &mut Editor, ui: &mut egui::Ui| editor.draw_workflow_toolbar(ui);
        click_test_panel(&mut editor, &ctx, "File", toolbar);
        click_test_panel(&mut editor, &ctx, "Review Custom Rust permission…", toolbar);
        assert!(editor.workflow.blocks_document_edits());
        test_panel_frame(&mut editor, &ctx, vec![], modal).drop_without_applying_deltas();
        click_test_panel(&mut editor, &ctx, "Allow compilation", modal);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(90);
        while !editor.scripts.has_active("probe") {
            editor.scripts.poll(&editor.document, &editor.registry);
            if let Some(error) = editor.scripts.errors.get("probe") {
                panic!("{}: {error}", editor.scripts.status);
            }
            assert!(
                std::time::Instant::now() < deadline,
                "{}",
                editor.scripts.status
            );
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert_eq!(fs::read(&build_marker).unwrap(), b"build");
        assert_eq!(fs::read(&macro_marker).unwrap(), b"macro");
        assert_eq!(
            open(&first).custom_consent().unwrap().choice(),
            Some(Choice::Allow)
        );
        assert!(open(&first).compile_root().is_ok());
        assert!(
            open(&second)
                .compile_root()
                .unwrap_err()
                .contains("needs permission")
        );
        assert_eq!(fs::read(first).unwrap(), authored);
        assert_eq!(fs::read(second).unwrap(), authored);
    }

    fn inspector_fixture(
        objects: Vec<module_engine_core::AuthoredObject>,
        prefabs: std::collections::BTreeMap<String, module_engine_core::Prefab>,
    ) -> (module_engine_script::TestArtifactGuard, Editor) {
        let mut document = demo_document(WorldKind::Objects);
        document.root.nodes.truncate(4);
        document.root.edges.truncate(3);
        document.custom_sources.clear();
        let mut game = module_engine_core::GameProject::empty();
        game.prefabs = prefabs;
        game.scenes.get_mut("empty").unwrap().objects = objects;
        document.game = Some(game);
        crate::engine_profiles::finish_template(
            &mut document,
            crate::engine_profiles::ProfileKind::Neutral,
            &project::source_root(),
        )
        .unwrap();
        let (fixture, mut editor) = isolated_editor(document);
        editor.game_workbench.scene = "empty".into();
        (fixture, editor)
    }

    fn apply_inspector_json(
        editor: &mut Editor,
        ctx: &egui::Context,
        components: &serde_json::Value,
    ) {
        let inspector = Editor::scene_inspector_panel;
        let output = test_panel_frame(editor, ctx, vec![], inspector);
        let text = output
            .shapes
            .iter()
            .find_map(|shape| match &shape.shape {
                egui::Shape::Text(text) if text.galley.text().contains("\"components\"") => {
                    Some(text.pos + Vec2::splat(8.))
                }
                _ => None,
            })
            .expect("Advanced object JSON field");
        click_test_panel_at(editor, ctx, text, inspector);
        test_panel_frame(
            editor,
            ctx,
            vec![
                egui::Event::Key {
                    key: egui::Key::A,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers: egui::Modifiers::COMMAND,
                },
                egui::Event::Paste(
                    serde_json::json!({"components":components,"overrides":{},"references":{}})
                        .to_string(),
                ),
            ],
            inspector,
        )
        .drop_without_applying_deltas();
        click_test_panel(editor, ctx, "Apply raw JSON", inspector);
        assert_eq!(
            serde_json::json!(
                editor.document.game.as_ref().unwrap().scenes["empty"].objects[0].components
            ),
            *components,
            "{}",
            editor.status,
        );
    }

    #[test]
    fn inspector_history_preserves_opaque_paths_and_rejects_missing_files() {
        use super::editor_workflow::Command;
        use module_engine_core::{AuthoredObject, WorldObject};
        use serde_json::json;

        let archive = json!({"path":"waypoints/route-A","payload":{"literal.key":[null, {"path":"asset://opaque"}]}});
        let mut failures = Vec::new();
        for missing_file in [false, true] {
            let (fixture, mut editor) = inspector_fixture(
                vec![AuthoredObject::new(WorldObject {
                    id: 1,
                    parent: None,
                    transform: Default::default(),
                    color: [255; 4],
                })],
                Default::default(),
            );
            editor.game_workbench.select(Some(1));
            let before = editor.document.clone();
            let (components, resource) = if missing_file {
                let path = fixture.path().join("palette.png");
                let file = std::fs::File::create(&path).unwrap();
                let mut encoder = png::Encoder::new(file, 1, 1);
                encoder.set_color(png::ColorType::Rgba);
                encoder
                    .write_header()
                    .unwrap()
                    .write_image_data(&[255; 4])
                    .unwrap();
                (
                    json!({"material":{"base_color_texture":"palette.png"}}),
                    Some(path),
                )
            } else {
                (json!({"archive.navigation":archive}), None)
            };
            let ctx = egui::Context::default();
            ctx.all_styles_mut(|style| style.animation_time = 0.);
            let inspector = Editor::scene_inspector_panel;
            click_test_panel(
                &mut editor,
                &ctx,
                "Advanced: components / overrides / references",
                inspector,
            );
            apply_inspector_json(&mut editor, &ctx, &components);
            let authored = editor.document.clone();
            assert!(editor.save(), "{}", editor.status);
            assert_eq!(
                project::read(std::path::Path::new(&editor.path)).unwrap(),
                authored
            );
            click_test_panel(&mut editor, &ctx, "Save checkpoint", Editor::history_panel);
            assert!(
                editor.status.starts_with("Version ") && editor.status.ends_with(" saved"),
                "{}",
                editor.status
            );

            editor.dispatch_command(Command::Undo, &ctx);
            assert_eq!(editor.document, before, "{}", editor.status);
            let initial_cursor = editor.history.cursor();
            if let Some(path) = resource {
                std::fs::remove_file(path).unwrap();
            }
            editor.dispatch_command(Command::Redo, &ctx);
            if missing_file {
                assert!(
                    editor
                        .status
                        .starts_with("Version not restored: palette.png:"),
                    "{}",
                    editor.status
                );
                assert_eq!(editor.document, before);
                assert_eq!(editor.history.cursor(), initial_cursor);
            } else if editor.document == authored {
                editor.dispatch_command(Command::Undo, &ctx);
                assert_eq!(editor.document, before);
            } else {
                failures.push(format!("Redo: {}", editor.status));
            }

            click_test_panel(&mut editor, &ctx, "Saved versions", Editor::history_panel);
            click_test_panel(&mut editor, &ctx, "Restore", Editor::history_panel);
            if missing_file {
                assert!(
                    editor
                        .status
                        .starts_with("Version not restored: palette.png:"),
                    "{}",
                    editor.status
                );
                assert_eq!(editor.document, before);
                assert_eq!(editor.history.cursor(), initial_cursor);
            } else if editor.document != authored {
                failures.push(format!("Restore: {}", editor.status));
            } else {
                let mut later = components;
                later["archive.navigation"]["path"] = json!("waypoints/route-B");
                apply_inspector_json(&mut editor, &ctx, &later);
                editor.dispatch_command(Command::Undo, &ctx);
                assert_eq!(editor.document, authored, "{}", editor.status);
            }
        }
        assert!(failures.is_empty(), "{}", failures.join("\n"));
    }

    fn linked_template_control(
        editor: &mut Editor,
        ctx: &egui::Context,
        label: &str,
    ) -> Option<egui::Pos2> {
        let output = test_panel_frame(editor, ctx, vec![], Editor::scene_inspector_panel);
        let header = text_center(&output, "Linked template source: Alpha");
        output.shapes.iter().find_map(|shape| match &shape.shape {
            egui::Shape::Text(text) if text.pos.y > header.y && text.galley.text() == label => {
                Some(text.pos + text.galley.size() * 0.5)
            }
            _ => None,
        })
    }

    fn type_template_value(editor: &mut Editor, ctx: &egui::Context, from: &str, to: &str) {
        let control = linked_template_control(editor, ctx, from).expect("template value control");
        click_test_panel_at(editor, ctx, control, Editor::scene_inspector_panel);
        test_panel_frame(
            editor,
            ctx,
            vec![egui::Event::Paste(to.into())],
            Editor::scene_inspector_panel,
        );
        test_panel_frame(
            editor,
            ctx,
            vec![egui::Event::Key {
                key: egui::Key::Enter,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: Default::default(),
            }],
            Editor::scene_inspector_panel,
        );
        assert!(
            linked_template_control(editor, ctx, to).is_some(),
            "template field did not receive {to}"
        );
    }

    #[test]
    fn linked_template_inspector_retains_edits_across_selection_apply_discard_and_close() {
        use super::editor_workflow::Command;
        use module_engine_core::{AuthoredObject, Prefab, WorldObject};
        use serde_json::json;

        let templates = [(1, "Alpha", 0.37), (2, "Beta", 0.24)];
        let objects = templates
            .iter()
            .map(|&(id, name, _)| {
                let mut object = AuthoredObject::new(WorldObject {
                    id,
                    parent: None,
                    transform: Default::default(),
                    color: [255; 4],
                });
                object.prefab = Some(name.into());
                object
            })
            .collect();
        let prefabs = templates
            .iter()
            .map(|&(_, name, red)| {
                (
                    name.into(),
                    Prefab {
                        color: [255; 4],
                        components: [(
                            "material".into(),
                            json!({"base_color":[red, 0.81, 0.82, 0.83], "future.key":null}),
                        )]
                        .into(),
                    },
                )
            })
            .collect();
        let (_fixture, mut editor) = inspector_fixture(objects, prefabs);
        let authored = editor.document.clone();
        let ctx = egui::Context::default();
        ctx.all_styles_mut(|style| style.animation_time = 0.);
        let hierarchy = Editor::scene_hierarchy_panel;
        let inspector = Editor::scene_inspector_panel;

        click_test_panel(&mut editor, &ctx, "Alpha", hierarchy);
        click_test_panel(
            &mut editor,
            &ctx,
            "Linked template source: Alpha",
            inspector,
        );
        let material = linked_template_control(&mut editor, &ctx, "material")
            .expect("template material section");
        click_test_panel_at(&mut editor, &ctx, material, inspector);
        type_template_value(&mut editor, &ctx, "0.37", "0.68");
        assert_eq!(editor.document, authored);

        click_test_panel(&mut editor, &ctx, "Beta", hierarchy);
        let beta = test_panel_frame(&mut editor, &ctx, vec![], inspector);
        text_center(&beta, "Linked template source: Beta");
        let draft_was_visible = beta.shapes.iter().any(|shape| {
            matches!(&shape.shape, egui::Shape::Text(text) if text.galley.text() == "Inspector drafts · unapplied")
        });
        click_test_panel(&mut editor, &ctx, "Alpha", hierarchy);
        assert!(
            linked_template_control(&mut editor, &ctx, "0.68").is_some(),
            "Alpha lost the unapplied value after Alpha → Beta → Alpha (draft visible at Beta: {draft_was_visible})"
        );
        assert!(draft_was_visible);
        assert!(editor.has_unsaved_work());
        assert_eq!(editor.document, authored);

        click_test_panel(
            &mut editor,
            &ctx,
            "Apply template defaults to instances",
            inspector,
        );
        let mut applied = authored;
        applied
            .game
            .as_mut()
            .unwrap()
            .prefabs
            .get_mut("Alpha")
            .unwrap()
            .components
            .get_mut("material")
            .unwrap()["base_color"][0] = json!(0.68);
        assert_eq!(editor.document, applied, "{}", editor.status);
        assert!(!editor.game_workbench.has_inspector_drafts());
        editor.dispatch_command(Command::Save, &ctx);
        assert!(!editor.has_unsaved_work(), "{}", editor.status);

        type_template_value(&mut editor, &ctx, "0.68", "0.21");
        click_test_panel(&mut editor, &ctx, "Beta", hierarchy);
        test_panel_frame(&mut editor, &ctx, vec![], inspector);
        assert!(
            editor.has_unsaved_work(),
            "Alpha still has a draft while Beta is selected"
        );
        editor.dispatch_command(Command::Quit, &ctx);
        assert!(
            editor.workflow.blocks_document_edits(),
            "Quit must wait for the Inspector draft"
        );
        let modal = |editor: &mut Editor, ui: &mut egui::Ui| editor.draw_workflow_modals(ui.ctx());
        test_panel_frame(&mut editor, &ctx, vec![], modal);
        let guard = test_panel_frame(&mut editor, &ctx, vec![], modal);
        text_center(&guard, "Unsaved changes");
        click_test_panel(&mut editor, &ctx, "Cancel", modal);

        click_test_panel(&mut editor, &ctx, "Discard Inspector drafts", inspector);
        assert_eq!(editor.document, applied);
        assert!(!editor.has_unsaved_work());
        click_test_panel(&mut editor, &ctx, "Alpha", hierarchy);
        assert!(linked_template_control(&mut editor, &ctx, "0.68").is_some());
        editor.dispatch_command(Command::Quit, &ctx);
        assert!(!editor.workflow.blocks_document_edits());
    }

    fn click_authoring(editor: &mut Editor, ctx: &egui::Context, graph_id: u64, point: egui::Pos2) {
        authoring_frame(
            editor,
            ctx,
            graph_id,
            vec![egui::Event::PointerMoved(point)],
        )
        .drop_without_applying_deltas();
        for pressed in [true, false] {
            authoring_frame(
                editor,
                ctx,
                graph_id,
                vec![egui::Event::PointerButton {
                    pos: point,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: Default::default(),
                }],
            )
            .drop_without_applying_deltas();
        }
    }

    fn click_library_module(
        editor: &mut Editor,
        ctx: &egui::Context,
        graph_id: u64,
        query: &str,
        label: &str,
    ) {
        editor.module_search.clear();
        let frame = authoring_frame(editor, ctx, graph_id, vec![]);
        let search = text_center(&frame, "Search modules");
        frame.drop_without_applying_deltas();
        click_authoring(editor, ctx, graph_id, search);
        let frame = authoring_frame(editor, ctx, graph_id, vec![egui::Event::Text(query.into())]);
        let add = text_center(&frame, label);
        frame.drop_without_applying_deltas();
        assert_eq!(editor.module_search, query);
        click_authoring(editor, ctx, graph_id, add);
    }

    fn wait_for_preview(editor: &mut Editor) {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(45);
        while editor.preview_builder.is_pending() {
            editor.poll_candidates();
            assert!(
                std::time::Instant::now() < deadline,
                "GPU preview did not finish"
            );
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    }

    #[test]
    fn gpu_library_add_wire_render_and_history_use_real_pass_id() {
        module_engine_script::requires_offline_sdk!();
        crate::requires_editor_vulkan!();
        let root = crate::project::source_root();
        let mut document = crate::host::gpu_document(WorldKind::Objects, RenderPath::Forward);
        crate::host::ensure_authoring_configuration(&mut document);
        let mut editor = Editor::new(document, root.join("unused-gpu-authoring.json"));
        editor.playing = false;
        editor.authoring_intent = true;
        editor.graph_path = vec![
            editor
                .document
                .root
                .nodes
                .iter()
                .position(|n| n.module == "render.vulkan")
                .unwrap(),
        ];
        editor.delete_engine_node("aa");
        wait_for_preview(&mut editor);
        assert!(editor.runtime.is_some());
        let without_aa = editor.document.clone();
        let preserved_parameters = editor.document.engine.exposure.parameters.clone();
        let preserved_tonemap = editor.document.engine.exposure.variants["tonemap"].clone();
        let renderer_id = active_vulkan_node(&editor.document).unwrap().id.clone();
        editor.engine_layout = DockLayout::single(EditorType::ModuleGraph);
        let library = editor
            .engine_layout
            .split(1, dock::Axis::Horizontal)
            .unwrap();
        editor
            .engine_layout
            .choose(library, EditorType::ModuleLibrary);
        let graph_id = editor
            .engine_layout
            .panes()
            .into_iter()
            .find(|(_, kind)| *kind == EditorType::ModuleGraph)
            .unwrap()
            .0;
        editor.engine_panes.clear();
        editor.engine_panes.insert(
            graph_id,
            PaneMemory::new(
                panes::PaneSnapshot {
                    graph_scope: vec![renderer_id],
                    graph_zoom: 0.5,
                    ..Default::default()
                },
                &editor.document,
            ),
        );
        editor.graph_path.clear(); // the palette's independent pane is at root
        editor.reconcile_library_graph();
        let ctx = egui::Context::default();
        click_library_module(
            &mut editor,
            &ctx,
            graph_id,
            "FXAA",
            "+ Anti-aliasing (FXAA)",
        );
        let pass = editor.engine_panes[&graph_id]
            .graph_canvas
            .selected
            .clone()
            .unwrap();
        assert_ne!(pass, "aa");
        let added = editor.document.clone();
        assert!(!added.root.nodes.iter().any(|node| node.id == pass));
        assert!(
            active_vulkan_node(&added)
                .unwrap()
                .subgraph
                .as_ref()
                .unwrap()
                .nodes
                .iter()
                .any(|node| node.id == pass && node.module == "gpu.fxaa")
        );
        assert_eq!(added.engine.exposure.parameters, preserved_parameters);
        assert_eq!(added.engine.exposure.variants["tonemap"], preserved_tonemap);
        assert_eq!(added.project.variants["antialiasing"], "fxaa");
        for variant in added.engine.exposure.variants["antialiasing"]
            .options
            .values()
        {
            assert!(variant.commands.iter().all(|command| matches!(command,
                module_engine_core::RenderCommand::SetEnabled { pass: target, .. } if target == &pass)));
        }
        // A disconnected draft does not replace the last working renderer.
        wait_for_preview(&mut editor);
        assert!(editor.preview_builder.error.is_some());
        assert!(
            editor
                .runtime
                .as_ref()
                .unwrap()
                .render(64, 48, Camera::default())
                .is_ok()
        );
        editor.undo();
        assert_eq!(editor.document, without_aa);
        editor.redo();
        assert_eq!(editor.document, added);
        authoring_frame(&mut editor, &ctx, graph_id, vec![]).drop_without_applying_deltas();
        for (source, output_pin, target, input_pin) in [
            ("tonemap", "color", pass.as_str(), "color"),
            (pass.as_str(), "color", "encode", "color"),
        ] {
            let layout = &editor.engine_panes[&graph_id].graph_canvas.layout;
            let from = layout.outputs[&(source.into(), output_pin.into())].0;
            let to = layout.inputs[&(target.into(), input_pin.into())].0;
            click_authoring(&mut editor, &ctx, graph_id, from);
            click_authoring(&mut editor, &ctx, graph_id, to);
            assert!(
                active_vulkan_node(&editor.document)
                    .unwrap()
                    .subgraph
                    .as_ref()
                    .unwrap()
                    .edges
                    .contains(&make_edge(source, output_pin, target, input_pin)),
                "pin gesture must create the real connection: {}",
                editor.status
            );
        }
        let wired = editor.document.clone();
        editor.undo();
        assert!(
            !active_vulkan_node(&editor.document)
                .unwrap()
                .subgraph
                .as_ref()
                .unwrap()
                .edges
                .contains(&make_edge(&pass, "color", "encode", "color"))
        );
        editor.redo();
        assert_eq!(editor.document, wired);
        wait_for_preview(&mut editor);
        assert!(editor.runtime_error.is_none(), "{:?}", editor.runtime_error);
        assert!(
            editor.preview_builder.error.is_none(),
            "{:?}",
            editor.preview_builder.error
        );
        let frame = editor
            .runtime
            .as_ref()
            .unwrap()
            .render(96, 64, Camera::default())
            .unwrap();
        assert_eq!(frame.rgba.len(), 96 * 64 * 4);
        assert!(
            frame
                .rgba
                .as_chunks::<4>()
                .0
                .windows(2)
                .any(|pixels| pixels[0] != pixels[1])
        );
        // SSAO needs three resources, not just a color cable. Rebuild it by
        // the same Library/pin gestures and expose its real strength parameter.
        editor.graph_path = vec![
            editor
                .document
                .root
                .nodes
                .iter()
                .position(|node| node.module == "render.vulkan")
                .unwrap(),
        ];
        editor.delete_engine_node("ao");
        editor.graph_path.clear();
        click_library_module(
            &mut editor,
            &ctx,
            graph_id,
            "SSAO",
            "+ Ambient occlusion (SSAO)",
        );
        let ao = editor.engine_panes[&graph_id]
            .graph_canvas
            .selected
            .clone()
            .unwrap();
        assert_ne!(ao, pass);
        assert_eq!(
            active_vulkan_node(&editor.document)
                .unwrap()
                .subgraph
                .as_ref()
                .unwrap()
                .nodes
                .iter()
                .find(|node| node.id == ao)
                .unwrap()
                .module,
            "gpu.ssao"
        );
        // The graph pane is painted before Library. Its pin geometry must be
        // read from the next actual frame, after the newly added node appears.
        authoring_frame(&mut editor, &ctx, graph_id, vec![]).drop_without_applying_deltas();
        for (source, output_pin, target, input_pin) in [
            ("geometry", "color", ao.as_str(), "color"),
            ("geometry", "normals", ao.as_str(), "normals"),
            ("geometry", "depth", ao.as_str(), "depth"),
            (ao.as_str(), "color", "tonemap", "color"),
        ] {
            let layout = &editor.engine_panes[&graph_id].graph_canvas.layout;
            let from = layout.outputs[&(source.into(), output_pin.into())].0;
            let to = layout.inputs[&(target.into(), input_pin.into())].0;
            click_authoring(&mut editor, &ctx, graph_id, from);
            click_authoring(&mut editor, &ctx, graph_id, to);
            assert!(
                active_vulkan_node(&editor.document)
                    .unwrap()
                    .subgraph
                    .as_ref()
                    .unwrap()
                    .edges
                    .contains(&make_edge(source, output_pin, target, input_pin)),
                "{source}.{output_pin} -> {target}.{input_pin}; from={from:?}; to={to:?}; rect={:?}; pending={:?}; {}",
                editor.engine_panes[&graph_id].graph_canvas.layout.rect,
                editor.engine_panes[&graph_id].graph_canvas.pending,
                editor.status
            );
        }
        wait_for_preview(&mut editor);
        assert!(
            editor.preview_builder.error.is_none(),
            "{:?}",
            editor.preview_builder.error
        );
        assert!(
            editor
                .runtime
                .as_ref()
                .unwrap()
                .render(96, 64, Camera::default())
                .is_ok()
        );
        let settings_ctx = egui::Context::default();
        settings_ctx.all_styles_mut(|style| style.animation_time = 0.);
        let settings_frame = |editor: &mut Editor, events| {
            settings_ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        Vec2::new(1000., 1400.),
                    )),
                    events,
                    ..Default::default()
                },
                |ui| editor.engine_settings_panel(ui),
            )
        };
        let output = settings_frame(&mut editor, vec![]);
        let header = text_center(&output, "Expose an existing GPU parameter");
        output.drop_without_applying_deltas();
        for pressed in [true, false] {
            settings_frame(
                &mut editor,
                vec![
                    egui::Event::PointerMoved(header),
                    egui::Event::PointerButton {
                        pos: header,
                        button: egui::PointerButton::Primary,
                        pressed,
                        modifiers: Default::default(),
                    },
                ],
            )
            .drop_without_applying_deltas();
        }
        let output = settings_frame(&mut editor, vec![]);
        let expose = text_center(&output, &format!("Expose {ao}.strength"));
        output.drop_without_applying_deltas();
        for pressed in [true, false] {
            settings_frame(
                &mut editor,
                vec![
                    egui::Event::PointerMoved(expose),
                    egui::Event::PointerButton {
                        pos: expose,
                        button: egui::PointerButton::Primary,
                        pressed,
                        modifiers: Default::default(),
                    },
                ],
            )
            .drop_without_applying_deltas();
        }
        let parameter = &editor.document.engine.exposure.parameters[&format!("{ao}.strength")];
        assert_eq!(parameter.target.pass, ao);
        assert_eq!(parameter.target.name, "strength");
        wait_for_preview(&mut editor);
        assert!(editor.runtime_error.is_none(), "{:?}", editor.runtime_error);
        // Palette insertion also brings the selected node into view when the
        // user had panned far away. Its chosen zoom remains unchanged.
        editor
            .engine_panes
            .get_mut(&graph_id)
            .unwrap()
            .graph_canvas
            .pan = Vec2::new(-4000., 3000.);
        editor
            .engine_panes
            .get_mut(&graph_id)
            .unwrap()
            .graph_canvas
            .zoom = 0.65;
        click_library_module(
            &mut editor,
            &ctx,
            graph_id,
            "FXAA",
            "+ Anti-aliasing (FXAA)",
        );
        authoring_frame(&mut editor, &ctx, graph_id, vec![]).drop_without_applying_deltas();
        let canvas = &editor.engine_panes[&graph_id].graph_canvas;
        let selected = canvas.selected.as_ref().unwrap();
        assert_ne!(selected, &pass);
        assert_ne!(selected, &ao);
        assert_eq!(canvas.zoom, 0.65);
        assert!(
            canvas
                .layout
                .rect
                .unwrap()
                .contains_rect(canvas.layout.headers[selected])
        );
    }

    #[test]
    fn palette_follows_focused_graph_scope_and_keeps_workspace_targets_separate() {
        let root = crate::project::source_root();
        let mut editor = Editor::new(
            crate::host::gpu_document(WorldKind::Objects, RenderPath::Forward),
            root.join("unused-palette-scopes.json"),
        );
        editor.playing = false;
        editor.authoring_intent = true;
        editor.engine_layout = DockLayout::single(EditorType::ModuleGraph);
        let second = editor
            .engine_layout
            .split(1, dock::Axis::Horizontal)
            .unwrap();
        let library = editor
            .engine_layout
            .split(second, dock::Axis::Vertical)
            .unwrap();
        editor
            .engine_layout
            .choose(library, EditorType::ModuleLibrary);
        let graphs = editor
            .engine_layout
            .panes()
            .into_iter()
            .filter_map(|(id, kind)| (kind == EditorType::ModuleGraph).then_some(id))
            .collect::<Vec<_>>();
        let root_graph = graphs[0];
        let gpu_graph = graphs[1];
        let renderer = active_vulkan_node(&editor.document).unwrap().id.clone();
        editor.engine_panes.clear();
        editor.engine_panes.insert(
            root_graph,
            PaneMemory::new(Default::default(), &editor.document),
        );
        editor.engine_panes.insert(
            gpu_graph,
            PaneMemory::new(
                panes::PaneSnapshot {
                    graph_scope: vec![renderer.clone()],
                    ..Default::default()
                },
                &editor.document,
            ),
        );
        let ctx = egui::Context::default();
        let dock_frame = |editor: &mut Editor, events| {
            let mut panes = vec![];
            ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        Vec2::new(1400., 800.),
                    )),
                    events,
                    ..Default::default()
                },
                |ui| {
                    let available = editor.available_editors();
                    panes = editor.draw_window_dock(ui, &available).panes;
                    editor.reconcile_library_graph();
                },
            )
            .drop_without_applying_deltas();
            panes
        };
        let activate = |editor: &mut Editor, id| {
            let panes = dock_frame(editor, vec![]);
            let point = panes
                .iter()
                .find(|pane| pane.id == id)
                .unwrap()
                .rect
                .center();
            for pressed in [true, false] {
                dock_frame(
                    editor,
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
            }
        };
        activate(&mut editor, gpu_graph);
        assert_eq!(editor.library_graph_context().unwrap().0, gpu_graph);
        activate(&mut editor, library);
        assert_eq!(editor.library_graph_context().unwrap().0, gpu_graph);
        assert!(
            editor
                .module_choices(&editor.library_graph_context().unwrap().1)
                .iter()
                .any(|module| module.id == "gpu.ssao")
        );
        // Inserting the root node before the renderer changes its index but not
        // the remembered nested scope's stable IDs.
        editor.document.root.nodes.insert(
            0,
            make_node(
                "unrelated",
                "scalar.value",
                "Scalar",
                [0., 0.],
                serde_json::json!({"value":1.}),
            ),
        );
        let count = active_vulkan_node(&editor.document)
            .unwrap()
            .subgraph
            .as_ref()
            .unwrap()
            .nodes
            .len();
        editor.add_library_node("gpu.ssao");
        assert_eq!(
            active_vulkan_node(&editor.document)
                .unwrap()
                .subgraph
                .as_ref()
                .unwrap()
                .nodes
                .len(),
            count + 1
        );
        assert_eq!(
            editor.engine_panes[&gpu_graph].snapshot.graph_scope,
            vec![renderer]
        );
        assert!(
            editor.engine_panes[&root_graph]
                .graph_canvas
                .selected
                .is_none()
        );
        activate(&mut editor, root_graph);
        assert_eq!(editor.library_graph_context().unwrap().0, root_graph);
        assert!(
            !editor
                .module_choices(&[])
                .iter()
                .any(|module| module.id.starts_with("gpu."))
        );
        editor.add_library_node("scalar.value");
        let selected = editor.engine_panes[&root_graph]
            .graph_canvas
            .selected
            .clone()
            .unwrap();
        assert!(
            editor
                .document
                .root
                .nodes
                .iter()
                .any(|node| node.id == selected && node.module == "scalar.value")
        );
        editor.workspace = WorkspaceKind::Project;
        editor.project_layout = DockLayout::single(EditorType::ModuleGraph);
        editor.project_panes.clear();
        editor.reconcile_library_graph();
        assert_eq!(editor.library_graph_context().unwrap().0, 1);
        assert!(editor.library_graph_context().unwrap().1.is_empty());
        editor.workspace = WorkspaceKind::Engine;
        editor.reconcile_library_graph();
        assert_eq!(editor.library_graph_context().unwrap().0, root_graph);
        // Closing the remembered graph selects a surviving graph, never a
        // Library pane with a coincidentally empty graph_path.
        editor.engine_layout.close(root_graph);
        editor.reconcile_library_graph();
        assert_eq!(editor.library_graph_context().unwrap().0, gpu_graph);
        // Two renderer scopes can have identical local node IDs. Their Custom
        // shader sources are document-wide and must remain independent.
        let renderer_id = active_vulkan_node(&editor.document).unwrap().id.clone();
        let mut alternative = active_vulkan_node(&editor.document).unwrap().clone();
        alternative.id = "alternative".into();
        editor.document.root.nodes.push(alternative);
        editor
            .engine_panes
            .get_mut(&gpu_graph)
            .unwrap()
            .snapshot
            .graph_scope = vec!["alternative".into()];
        editor.add_library_node("gpu.custom");
        let custom = editor.engine_panes[&gpu_graph]
            .graph_canvas
            .selected
            .clone()
            .unwrap();
        let first_source = editor
            .document
            .root
            .nodes
            .iter()
            .find(|node| node.id == "alternative")
            .unwrap()
            .subgraph
            .as_ref()
            .unwrap()
            .nodes
            .iter()
            .find(|node| node.id == custom)
            .unwrap()
            .params["source_id"]
            .as_str()
            .unwrap()
            .to_owned();
        let original_source = editor.document.shader_sources[&first_source].clone();
        editor
            .engine_panes
            .get_mut(&gpu_graph)
            .unwrap()
            .snapshot
            .graph_scope = vec![renderer_id];
        editor.add_library_node("gpu.custom");
        let second_source = active_vulkan_node(&editor.document)
            .unwrap()
            .subgraph
            .as_ref()
            .unwrap()
            .nodes
            .iter()
            .find(|node| node.id == custom)
            .unwrap()
            .params["source_id"]
            .as_str()
            .unwrap();
        assert_ne!(first_source, second_source);
        assert_eq!(
            editor.document.shader_sources[&first_source],
            original_source
        );
        let before = editor.document.clone();
        editor.distribution = None;
        editor.add_library_node("gpu.ssao");
        assert_eq!(
            editor.document, before,
            "missing Full authorization must block palette edits"
        );
    }

    #[test]
    fn gpu_connections_reject_hdr_to_ldr_without_losing_previous_wire() {
        let root = crate::project::source_root();
        let mut editor = Editor::new(
            crate::host::gpu_document(WorldKind::Objects, RenderPath::Forward),
            root.join("unused-resource-contract.json"),
        );
        editor.authoring_intent = true;
        editor.graph_path = vec![
            editor
                .document
                .root
                .nodes
                .iter()
                .position(|n| n.module == "render.vulkan")
                .unwrap(),
        ];
        let before = editor.document.clone();
        editor.engine_actions(vec![CanvasAction::Connect {
            from_node: "geometry".into(),
            from_port: "color".into(),
            to_node: "aa".into(),
            to_port: "color".into(),
        }]);
        assert_eq!(editor.document, before);
        assert!(editor.status.contains("hdr_linear") && editor.status.contains("ldr_linear"));
        assert!(editor.graph_canvas.message.is_some());
    }

    #[test]
    fn switching_render_path_reconciles_actual_ids_preserves_controls_and_undo() {
        let root = crate::project::source_root();
        let software = Editor::new(
            module_engine_core::demo_document(WorldKind::Objects),
            root.join("unused-software-palette.json"),
        );
        let software_index = software
            .document
            .root
            .nodes
            .iter()
            .position(|node| software.registry.is_renderer(&node.module))
            .unwrap();
        assert!(software.module_available_in_scope("render.rasterize", &[software_index]));
        assert!(!software.module_available_in_scope("render.rasterize", &[]));
        assert!(!software.module_available_in_scope("gpu.fxaa", &[software_index]));

        let starter = crate::host::gpu_document(WorldKind::Objects, RenderPath::Forward);
        let (sources, _) = isolated_editor(starter.clone());
        let root = sources.path();
        let alternate_renderer = "fixture.pass-renderer";
        let composition = module_engine_player::composition_with(root, |modules, _| {
            let mut descriptor = modules.descriptor("render.vulkan").unwrap().clone();
            descriptor.id = alternate_renderer.into();
            modules.register_renderer_with_adapter(
                descriptor,
                module_engine_vulkan::VulkanAdapter::new(root.to_owned()),
                |_, _| Ok(Box::new(module_engine_core::SoftwareRenderer)),
            )
        })
        .unwrap();
        let _installation = host::world_fixture::Installation::with_composition(root, composition);
        for (renderer_module, path) in [
            ("render.vulkan", RenderPath::Forward),
            ("render.vulkan", RenderPath::Deferred),
            (alternate_renderer, RenderPath::Forward),
            (alternate_renderer, RenderPath::Deferred),
        ] {
            let mut document = starter.clone();
            crate::engine_profiles::finish_template(
                &mut document,
                crate::engine_profiles::ProfileKind::Neutral,
                root,
            )
            .unwrap();
            crate::host::ensure_authoring_configuration(&mut document);
            document
                .engine
                .exposure
                .variants
                .get_mut("tonemap")
                .unwrap()
                .label = "Authored tone choices".into();
            document
                .project
                .parameters
                .insert("exposure".into(), serde_json::json!(1.4));
            let mut alternative = active_vulkan_node(&document).unwrap().clone();
            alternative.id = "alternative".into();
            let alternative_graph = alternative.subgraph.clone();
            document.root.nodes.insert(0, alternative);
            document
                .root
                .edges
                .push(make_edge("extract", "scene", "alternative", "scene"));
            let mut editor = Editor::new(document, root.join("unused-switch-path.json"));
            editor.authoring_intent = true;
            editor.graph_path = vec![
                editor
                    .document
                    .root
                    .nodes
                    .iter()
                    .position(|node| node.id == "renderer")
                    .unwrap(),
            ];
            editor.delete_engine_node("aa");
            editor.add_node("gpu.fxaa");
            let replacement = editor.graph_canvas.selected.clone().unwrap();
            editor.engine_actions(vec![
                CanvasAction::Connect {
                    from_node: "tonemap".into(),
                    from_port: "color".into(),
                    to_node: replacement.clone(),
                    to_port: "color".into(),
                },
                CanvasAction::Connect {
                    from_node: replacement.clone(),
                    from_port: "color".into(),
                    to_node: "encode".into(),
                    to_port: "color".into(),
                },
            ]);
            let before = editor.document.clone();
            let tone = before.engine.exposure.variants["tonemap"].clone();
            editor.switch_gpu_path("renderer.absent", "forward");
            assert_eq!(editor.document, before);
            assert!(editor.status.contains("does not provide this render path"));

            editor.switch_gpu_path(
                renderer_module,
                match path {
                    RenderPath::Forward => "forward",
                    RenderPath::Deferred => "deferred",
                },
            );
            let switched = editor.document.clone();
            let connected = registered_pass_renderer(&switched, &editor.registry).unwrap();
            assert_eq!(connected.module, renderer_module);
            let renderer_index = switched
                .root
                .nodes
                .iter()
                .position(|node| node.id == connected.id)
                .unwrap();
            editor.graph_path = vec![renderer_index];
            assert!(editor.module_available_here("gpu.fxaa"));
            assert!(!editor.module_available_here("render.rasterize"));
            assert!(editor.prepares_renderer_in_background());
            assert!(
                document_render_targets(&switched, &editor.registry)
                    .0
                    .contains("aa")
            );
            editor.graph_path.clear();
            assert_eq!(switched.engine.exposure.variants["tonemap"], tone);
            assert_eq!(
                switched.project.parameters["exposure"],
                serde_json::json!(1.4)
            );
            assert_eq!(
                switched
                    .root
                    .nodes
                    .iter()
                    .find(|node| node.id == "alternative")
                    .unwrap()
                    .subgraph,
                alternative_graph
            );
            let graph = connected.subgraph.as_deref().unwrap();
            assert!(graph.nodes.iter().any(|node| node.module
                == if path == RenderPath::Forward {
                    "gpu.forward"
                } else {
                    "gpu.gbuffer"
                }));
            let validator = module_engine_vulkan::RenderGraphValidator::new(graph).unwrap();
            for group in switched.engine.exposure.variants.values() {
                for variant in group.options.values() {
                    let mut overrides = module_engine_core::RenderOverrides::default();
                    overrides.apply_commands(&variant.commands).unwrap();
                    validator.validate(&overrides).unwrap();
                }
            }
            assert!(
                !switched
                    .engine
                    .exposure
                    .parameters
                    .values()
                    .any(|definition| definition.target.pass == replacement)
            );
            editor.undo();
            assert_eq!(editor.status, "Change undone");
            assert_eq!(editor.document, before);
            editor.redo();
            assert_eq!(editor.status, "Change redone");
            assert_eq!(editor.document, switched);
        }
    }

    #[test]
    fn rust_panel_prepares_hidden_game_recovers_bad_source_and_applies_to_game_backend() {
        use std::time::{Duration, Instant};

        module_engine_script::requires_offline_sdk!();
        crate::requires_editor_vulkan!();
        let root = crate::project::source_root();
        let id = "game-controller";
        let mut document = native_test_document();
        let good = document.custom_sources[id].clone();
        document
            .custom_sources
            .insert(id.into(), "fn update(".into());
        let mut editor = Editor::new(document, root.join("unused-hidden-game-rust.json"));
        editor.playing = false;
        editor.current_source = id.into();
        editor.custom_view = CustomView::Text;
        editor.game_workbench.set_deferred_preparation(true);
        let ctx = egui::Context::default();
        let frame = |editor: &mut Editor, events| {
            editor.poll_candidates();
            editor.tick_simulation(0.);
            ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        Vec2::new(1400., 1000.),
                    )),
                    events,
                    ..Default::default()
                },
                |ui| editor.custom_panel(ui),
            )
        };
        frame(&mut editor, vec![]).drop_without_applying_deltas();
        assert!(editor.game_workbench.host.is_none());
        assert!(editor.game_workbench.has_pending_preparation());
        // Each request can build a cold Custom SDK, including the rejected source.
        let phase_timeout = Duration::from_secs(90);
        let deadline = Instant::now() + phase_timeout;
        loop {
            frame(&mut editor, vec![]).drop_without_applying_deltas();
            if !editor.game_workbench.has_pending_preparation() {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "Game must finish rejecting the invalid Rust source: {:?}",
                editor.game_workbench.activity_snapshots()
            );
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(editor.game_workbench.host.is_none());
        let activities = editor.game_workbench.activity_snapshots();
        assert!(
            activities
                .iter()
                .any(|activity| activity.title == "Preparing Game"
                    && activity.state == crate::activity::ActivityState::Failed
                    && activity
                        .error
                        .as_deref()
                        .is_some_and(|error| error.contains("unclosed delimiter"))),
            "Game must report the Rust syntax error: {activities:?}"
        );
        let output = frame(&mut editor, vec![]);
        assert!(output.shapes.iter().any(|shape| matches!(&shape.shape, egui::Shape::Text(text) if text.galley.text().starts_with("Preparing Game:"))));
        output.drop_without_applying_deltas();
        editor
            .document
            .custom_sources
            .insert(id.into(), good.clone());
        editor.changed(false);
        let deadline = Instant::now() + phase_timeout;
        loop {
            frame(&mut editor, vec![]).drop_without_applying_deltas();
            if editor.game_workbench.host.is_some()
                && !editor.game_workbench.has_pending_preparation()
            {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "correcting the Rust text must retry initial host preparation without opening Game: {:?}",
                editor.game_workbench.activity_snapshots()
            );
            std::thread::sleep(Duration::from_millis(5));
        }
        let edited = format!("{good}\n// edited and applied from the standalone Rust pane\n");
        editor
            .document
            .custom_sources
            .insert(id.into(), edited.clone());
        editor.changed(false);
        editor.rust_edits.insert(id.into(), 0.);
        editor.last_tick = 2.;
        editor.poll_candidates();
        assert!(
            !editor.scripts.pending(id),
            "a game-only source must not compile into an unused legacy preview backend"
        );
        let output = frame(&mut editor, vec![]);
        assert!(output.shapes.iter().any(|shape| matches!(&shape.shape, egui::Shape::Text(text) if text.galley.text().contains("previous compiled version"))));
        let apply = text_center(&output, "Apply Rust");
        output.drop_without_applying_deltas();
        let deadline = Instant::now() + phase_timeout;
        for pressed in [true, false] {
            frame(
                &mut editor,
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
        assert!(
            editor
                .preparation_activities()
                .iter()
                .any(|activity| activity.title == format!("Rust Custom {id}")
                    && activity.state == crate::activity::ActivityState::Running)
        );
        loop {
            frame(&mut editor, vec![]).drop_without_applying_deltas();
            if editor.game_workbench.host.as_ref().unwrap().slots[id]
                .lock()
                .unwrap()
                .source()
                == edited
            {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "Rust Apply must update the Game instances: {:?}",
                editor.game_workbench.activity_snapshots()
            );
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(!editor.scripts.has_active(id));
        let output = frame(&mut editor, vec![]);
        assert!(output.shapes.iter().any(|shape| matches!(&shape.shape, egui::Shape::Text(text) if text.galley.text().contains("Game: current source is compiled"))));
        output.drop_without_applying_deltas();
        editor.game_execution_error = Some("Owned previous game execution error".into());
        editor.runtime_error = editor.game_execution_error.clone();
        editor.game_workbench.input.restart = true;
        editor.tick_simulation(0.);
        assert!(
            editor.runtime_error.is_none(),
            "explicit restart while paused must recover its previous game execution error"
        );
        editor.runtime_error = Some("Unrelated GPU diagnostic".into());
        editor.game_workbench.input.restart = true;
        editor.tick_simulation(0.);
        assert_eq!(
            editor.runtime_error.as_deref(),
            Some("Unrelated GPU diagnostic")
        );
    }

    #[test]
    fn deleting_aa_in_inspector_repairs_settings_connections_and_undo_redo_together() {
        let root = crate::project::source_root();
        let mut document = crate::host::gpu_document(WorldKind::Objects, RenderPath::Forward);
        crate::host::ensure_authoring_configuration(&mut document);
        // Another renderer can reuse local `aa` without keeping the active
        // renderer's deleted settings alive.
        let mut alternative = document
            .root
            .nodes
            .iter()
            .find(|node| node.id == "renderer")
            .unwrap()
            .clone();
        alternative.id = "unused-renderer".into();
        document.root.nodes.push(alternative);
        document
            .root
            .edges
            .push(make_edge("extract", "scene", "unused-renderer", "scene"));
        module_engine_core::set_project_variant(&mut document, "antialiasing", "off").unwrap();
        module_engine_core::set_project_parameter(
            &mut document,
            "exposure",
            serde_json::json!(1.4),
        )
        .unwrap();
        document
            .project
            .rules
            .push(module_engine_core::VariantRule {
                group: "antialiasing".into(),
                variant: "fxaa".into(),
                condition: module_engine_core::RuleCondition::Time {
                    op: module_engine_core::Comparison::Greater,
                    value: 1.,
                },
            });
        let original = document.clone();
        let mut editor = Editor::new(document, root.join("unused-aa-delete.json"));
        editor.authoring_intent = true;
        editor.graph_path = vec![
            editor
                .document
                .root
                .nodes
                .iter()
                .position(|node| node.module == "render.vulkan")
                .unwrap(),
        ];
        editor.graph_canvas.selected = Some("aa".into());
        let ctx = egui::Context::default();
        let draw = |editor: &mut Editor, events| {
            ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        Vec2::new(900., 600.),
                    )),
                    events,
                    ..Default::default()
                },
                |ui| editor.node_inspector(ui),
            )
        };
        let output = draw(&mut editor, vec![]);
        let click = output
            .shapes
            .iter()
            .find_map(|shape| match &shape.shape {
                egui::Shape::Text(text) if text.galley.text() == "Delete" => {
                    Some(text.pos + text.galley.size() * 0.5)
                }
                _ => None,
            })
            .expect("inspector delete button is visible");
        output.drop_without_applying_deltas();
        for pressed in [true, false] {
            draw(
                &mut editor,
                vec![
                    egui::Event::PointerMoved(click),
                    egui::Event::PointerButton {
                        pos: click,
                        button: egui::PointerButton::Primary,
                        pressed,
                        modifiers: Default::default(),
                    },
                ],
            )
            .drop_without_applying_deltas();
        }
        let deleted = editor.document.clone();
        assert!(!editor.graph().nodes.iter().any(|node| node.id == "aa"));
        assert!(
            editor
                .graph()
                .edges
                .contains(&make_edge("tonemap", "color", "encode", "color"))
        );
        assert!(
            !deleted
                .engine
                .exposure
                .variants
                .contains_key("antialiasing")
        );
        assert!(!deleted.project.variants.contains_key("antialiasing"));
        assert!(deleted.project.rules.is_empty());
        assert_eq!(
            deleted.project.parameters["exposure"],
            serde_json::json!(1.4)
        );
        assert_eq!(
            deleted.engine.exposure.parameters,
            original.engine.exposure.parameters
        );
        assert!(
            !validate_graph(&deleted, &editor.registry)
                .iter()
                .any(|diagnostic| diagnostic.severity == Severity::Error)
        );
        let commands = module_engine_core::project_commands(&deleted, 0.).unwrap();
        let render = commands
            .into_iter()
            .filter_map(|command| match command {
                ControlCommand::Render(command) => Some(command),
                _ => None,
            })
            .collect::<Vec<_>>();
        let mut overrides = module_engine_core::RenderOverrides::default();
        overrides.apply_commands(&render).unwrap();
        module_engine_vulkan::validate_overrides_at(editor.graph(), &overrides, &root).unwrap();
        editor.undo();
        assert_eq!(editor.document, original);
        editor.redo();
        assert_eq!(editor.document, deleted);
    }

    #[test]
    fn deleting_scoped_names_preserves_other_targets_and_renderer_deletion_cleans_all() {
        let root = crate::project::source_root();
        let mut document = crate::host::gpu_document(WorldKind::Objects, RenderPath::Forward);
        crate::host::ensure_authoring_configuration(&mut document);
        document.root.nodes.push(make_node(
            "aa",
            "scalar.value",
            "Unrelated scope",
            [0., 0.],
            serde_json::json!({"value":1.}),
        ));
        let mut editor = Editor::new(document, root.join("unused-scope-delete.json"));
        editor.authoring_intent = true;
        let exposure = editor.document.engine.exposure.clone();
        editor.delete_engine_node("aa");
        assert_eq!(editor.document.engine.exposure, exposure);
        assert!(
            document_render_targets(&editor.document, &editor.registry)
                .0
                .contains("aa")
        );
        editor.delete_engine_node("renderer");
        assert!(editor.document.engine.exposure.parameters.is_empty());
        assert!(editor.document.engine.exposure.variants.is_empty());
        assert!(
            document_render_targets(&editor.document, &editor.registry)
                .0
                .is_empty()
        );
    }

    #[test]
    fn aa_checkbox_reports_background_work_and_preserves_the_running_copy() {
        module_engine_script::requires_offline_sdk!();
        crate::requires_editor_vulkan!();
        use std::{
            sync::Arc,
            time::{Duration, Instant},
        };
        let root = crate::project::source_root();
        let mut editor = Editor::new(native_test_document(), root.join("unused-aa-status.json"));
        editor.playing = false;
        editor.game_workbench.scene = "arena".into();
        let deadline = Instant::now() + Duration::from_secs(45);
        while editor.preview_builder.is_pending() {
            editor.poll_candidates();
            assert!(Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(5));
        }
        let (asset_root, compile, kind) = editor.game_context().unwrap();
        editor
            .game_workbench
            .ensure(&editor.document, &asset_root, compile.as_deref(), kind)
            .unwrap();
        editor
            .game_workbench
            .ensure_preview(&editor.document, &asset_root, compile.as_deref(), kind)
            .unwrap();
        editor
            .game_workbench
            .host
            .as_mut()
            .unwrap()
            .session
            .apply_commands(&[module_engine_core::WorldCommand::SetPosition {
                id: 1,
                position: [3., 0., 4.],
            }])
            .unwrap();
        let retained_state = editor
            .game_workbench
            .host
            .as_ref()
            .unwrap()
            .session
            .state()
            .clone();
        let retained_slot = editor
            .game_workbench
            .host
            .as_ref()
            .unwrap()
            .slots
            .values()
            .next()
            .unwrap()
            .clone();
        editor.game_workbench.set_deferred_preparation(true);
        editor.graph_path = vec![
            editor
                .document
                .root
                .nodes
                .iter()
                .position(|node| node.module == "render.vulkan")
                .unwrap(),
        ];
        let ctx = egui::Context::default();
        let draw = |editor: &mut Editor, events| {
            editor.poll_candidates();
            editor.tick_simulation(1. / 60.);
            editor
                .game_workbench
                .ensure_preview(&editor.document, &asset_root, compile.as_deref(), kind)
                .unwrap();
            // Exercise the old device while a replacement compiles, as Game
            // does in native UI. Preparation must not hold its render lock.
            editor
                .game_workbench
                .host
                .as_mut()
                .unwrap()
                .render(160, 90)
                .unwrap();
            let node = editor
                .graph()
                .nodes
                .iter()
                .find(|node| node.module == "gpu.fxaa")
                .unwrap()
                .clone();
            ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        Vec2::new(900., 600.),
                    )),
                    events,
                    ..Default::default()
                },
                |ui| {
                    editor.gpu_pass_controls(ui, &node);
                    crate::activity::draw_activity(ui, &editor.preparation_activities());
                },
            )
        };
        let output = draw(&mut editor, vec![]);
        let click = output
            .shapes
            .iter()
            .find_map(|shape| match &shape.shape {
                egui::Shape::Text(text) if text.galley.text() == "Base pass enabled" => {
                    Some(text.pos + text.galley.size() * 0.5)
                }
                _ => None,
            })
            .expect("AA checkbox is visible");
        output.drop_without_applying_deltas();
        draw(
            &mut editor,
            vec![
                egui::Event::PointerMoved(click),
                egui::Event::PointerButton {
                    pos: click,
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    modifiers: Default::default(),
                },
            ],
        )
        .drop_without_applying_deltas();
        let output = draw(
            &mut editor,
            vec![egui::Event::PointerButton {
                pos: click,
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: Default::default(),
            }],
        );
        assert_eq!(
            editor
                .graph()
                .nodes
                .iter()
                .find(|node| node.module == "gpu.fxaa")
                .unwrap()
                .params["enabled"],
            false
        );
        assert!(output.shapes.iter().any(|shape| matches!(&shape.shape, egui::Shape::Text(text) if text.galley.text().contains("Running:"))));
        output.drop_without_applying_deltas();
        let deadline = Instant::now() + Duration::from_secs(45);
        let mut responsive_frames = 0;
        loop {
            draw(&mut editor, vec![]).drop_without_applying_deltas();
            responsive_frames += 1;
            if !editor.preview_builder.is_pending()
                && !editor.game_workbench.has_pending_preparation()
                && !editor
                    .scripts
                    .activity_snapshots()
                    .iter()
                    .any(|activity| activity.state == crate::activity::ActivityState::Running)
            {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "AA preparation did not finish: {:?}",
                editor.preparation_activities()
            );
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(responsive_frames > 0);
        assert!(
            editor
                .preparation_activities()
                .iter()
                .all(|activity| activity.state != crate::activity::ActivityState::Running)
        );
        assert_eq!(
            editor.game_workbench.host.as_ref().unwrap().session.state(),
            &retained_state
        );
        assert!(Arc::ptr_eq(
            &retained_slot,
            editor
                .game_workbench
                .host
                .as_ref()
                .unwrap()
                .slots
                .values()
                .next()
                .unwrap()
        ));
        assert!(editor.runtime_error.is_none(), "{:?}", editor.runtime_error);
    }
    #[test]
    fn deferred_graph_apply_rechecks_the_editor_and_commits_one_undo() {
        module_engine_script::requires_offline_sdk!();
        crate::requires_editor_vulkan!();
        fn wait(editor: &mut Editor) -> Result<(), String> {
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
            while editor.game_workbench.has_pending_preparation() {
                editor.poll_graph_apply()?;
                assert!(
                    std::time::Instant::now() < deadline,
                    "graph preparation stalled"
                );
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
            Ok(())
        }
        let root = crate::project::source_root();
        let mut editor = Editor::new(native_test_document(), root.join("unused-graph-apply.json"));
        editor.playing = false;
        editor.authoring_intent = true;
        let (assets, compile, kind) = editor.game_context().unwrap();
        editor
            .game_workbench
            .ensure_preview(&editor.document, &assets, compile.as_deref(), kind)
            .unwrap();
        editor
            .game_workbench
            .preview_host
            .as_mut()
            .unwrap()
            .camera
            .yaw = 0.245;
        editor.game_workbench.set_deferred_preparation(true);
        let before = editor.document.clone();
        let cursor = editor.history.cursor();
        let mut candidate = before.clone();
        let graph = &mut candidate.game.as_mut().unwrap().execution;
        graph.stages[0].name.push_str(" approved");
        editor
            .game_workbench
            .stage_execution_draft_for_test(&before, graph.clone());
        editor
            .start_graph_apply(candidate.clone(), &assets)
            .unwrap();
        assert_eq!(editor.document, before);
        assert_eq!(editor.history.cursor(), cursor);
        editor.json_dirty = true;
        assert!(wait(&mut editor).unwrap_err().contains("project edit"));
        assert_eq!(editor.document, before);
        assert_eq!(editor.history.cursor(), cursor);
        assert!(editor.game_workbench.has_graph_draft());
        assert_eq!(
            editor
                .game_workbench
                .preview_host
                .as_ref()
                .unwrap()
                .camera
                .yaw,
            0.245
        );
        editor.json_dirty = false;
        editor
            .start_graph_apply(candidate.clone(), &assets)
            .unwrap();
        wait(&mut editor).unwrap();
        assert_eq!(editor.document, candidate);
        assert!(!editor.game_workbench.has_graph_draft());
        assert_eq!(editor.history.cursor(), cursor + 1);
        editor.undo();
        assert_eq!(editor.document, before);
        editor.redo();
        assert_eq!(editor.document, candidate);
    }

    #[test]
    fn graph_node_drag_preserves_game_and_scene_hosts() {
        module_engine_script::requires_offline_sdk!();
        crate::requires_editor_vulkan!();
        use std::{sync::Arc, time::Instant};
        let count = std::env::var("MODULE_ENGINE_GRAPH_DRAG_FRAMES")
            .ok()
            .and_then(|value| value.parse::<usize>().ok())
            .unwrap_or(12)
            .clamp(6, 240);
        let mut reports = vec![];
        for nested in [false, true] {
            let root = crate::project::source_root();
            let mut editor =
                Editor::new(native_test_document(), root.join("unused-graph-drag.json"));
            editor.playing = false;
            editor.authoring_intent = true;
            editor.game_workbench.scene = "arena".into();
            let (asset_root, compile, kind) = editor.game_context().unwrap();
            editor
                .game_workbench
                .ensure(&editor.document, &asset_root, compile.as_deref(), kind)
                .unwrap();
            editor
                .game_workbench
                .ensure_preview(&editor.document, &asset_root, compile.as_deref(), kind)
                .unwrap();
            let game_slot = editor
                .game_workbench
                .host
                .as_ref()
                .unwrap()
                .slots
                .values()
                .next()
                .unwrap()
                .clone();
            let preview_slot = editor
                .game_workbench
                .preview_host
                .as_ref()
                .unwrap()
                .slots
                .values()
                .next()
                .unwrap()
                .clone();
            if nested {
                editor.graph_path.push(
                    editor
                        .document
                        .root
                        .nodes
                        .iter()
                        .position(|node| node.module == "render.vulkan")
                        .unwrap(),
                );
            }
            editor.graph_canvas.zoom = 0.55;
            let id = editor.graph().nodes[0].id.clone();
            let initial_position = editor.graph().nodes[0].position;
            let ctx = egui::Context::default();
            let frame = |editor: &mut Editor, events| {
                let output = ctx.run_ui(
                    egui::RawInput {
                        screen_rect: Some(egui::Rect::from_min_size(
                            egui::Pos2::ZERO,
                            Vec2::new(1200., 720.),
                        )),
                        events,
                        ..Default::default()
                    },
                    |ui| editor.graph_panel(ui),
                );
                output.drop_without_applying_deltas();
            };
            frame(&mut editor, vec![]);
            let start = editor.graph_canvas.layout.headers[&id].center();
            frame(&mut editor, vec![egui::Event::PointerMoved(start)]);
            frame(
                &mut editor,
                vec![egui::Event::PointerButton {
                    pos: start,
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    modifiers: Default::default(),
                }],
            );
            let mut timings = vec![];
            let mut moved_frames = 0;
            for index in 1..=count {
                let began = Instant::now();
                let pointer = start + Vec2::new(index as f32 * 0.8, index as f32 * 0.25);
                let previous_position = editor.graph().nodes[0].position;
                frame(&mut editor, vec![egui::Event::PointerMoved(pointer)]);
                moved_frames += usize::from(editor.graph().nodes[0].position != previous_position);
                editor.tick_simulation(1. / 60.);
                editor
                    .game_workbench
                    .ensure_preview(&editor.document, &asset_root, compile.as_deref(), kind)
                    .unwrap();
                timings.push(began.elapsed().as_secs_f64() * 1000.);
            }
            frame(
                &mut editor,
                vec![egui::Event::PointerButton {
                    pos: start + Vec2::new(count as f32 * 0.8, count as f32 * 0.25),
                    button: egui::PointerButton::Primary,
                    pressed: false,
                    modifiers: Default::default(),
                }],
            );
            assert_ne!(editor.graph().nodes[0].position, initial_position);
            assert!(editor.runtime_error.is_none(), "{:?}", editor.runtime_error);
            let game_retained = Arc::ptr_eq(
                &game_slot,
                editor
                    .game_workbench
                    .host
                    .as_ref()
                    .unwrap()
                    .slots
                    .values()
                    .next()
                    .unwrap(),
            );
            let preview_retained = Arc::ptr_eq(
                &preview_slot,
                editor
                    .game_workbench
                    .preview_host
                    .as_ref()
                    .unwrap()
                    .slots
                    .values()
                    .next()
                    .unwrap(),
            );
            timings.sort_by(f64::total_cmp);
            reports.push(serde_json::json!({
                "scope":if nested {"gpu"} else {"root"}, "frames":count,
                "moved_frames":moved_frames,
                "median_ms":timings[count / 2], "p95_ms":timings[(count * 95 / 100).min(count - 1)],
                "max_ms":timings[count - 1], "game_host_retained":game_retained,
                "scene_host_retained":preview_retained,
                "timing_scope":"Headless egui graph draw/model edit plus stopped Game tick and Scene ensure; excludes native presentation and viewport rasterization"
            }));
            assert!(
                moved_frames > 0,
                "the benchmark must perform actual model edits"
            );
        }
        eprintln!("{}", serde_json::to_string_pretty(&reports).unwrap());
        if let Ok(path) = std::env::var("MODULE_ENGINE_GRAPH_DRAG_REPORT") {
            std::fs::write(path, serde_json::to_vec_pretty(&reports).unwrap()).unwrap();
        }
        assert!(
            reports
                .iter()
                .all(|report| report["game_host_retained"] == true
                    && report["scene_host_retained"] == true)
        );
    }
    #[test]
    fn invalid_custom_keeps_text_and_last_good_graph() {
        let (_sources, mut editor) = isolated_editor(demo_document(WorldKind::Objects));
        let before = editor.program.as_ref().unwrap().source().to_owned();
        editor
            .document
            .custom_sources
            .insert("speed".into(), "fn speed(".into());
        editor.parse_custom();
        assert!(editor.source_error.is_some());
        assert_eq!(editor.program.as_ref().unwrap().source(), before);
        assert_eq!(editor.document.custom_sources["speed"], "fn speed(");
    }
    #[test]
    fn world_switch_preserves_renderer_and_custom() {
        module_engine_script::requires_offline_sdk!();
        let root = project::source_root();
        let copies = module_engine_script::TestArtifactGuard::new(
            &root.join(".work/test-temp"),
            "legacy-world-migration",
        )
        .unwrap();
        let full = copies.path().join("full");
        crate::distribution::copy_native_fixture(&full);
        let migrated_root = copies.path().join("migrated");
        std::fs::create_dir(&migrated_root).unwrap();
        for (file, initial, target) in [
            ("objects-world.json", WorldKind::Objects, WorldKind::Ecs),
            ("ecs-world.json", WorldKind::Ecs, WorldKind::Objects),
        ] {
            // Exercise the migration of a pre-lock authored project. The
            // untouched graph-only inputs are covered by the codec tests.
            let archive = root.join("crates/editor/tests/fixtures/graphs").join(file);
            let archived_bytes = std::fs::read(&archive).unwrap();
            let mut input: serde_json::Value = serde_json::from_slice(&archived_bytes).unwrap();
            input["schema_version"] = serde_json::json!(3);
            input["game"] = serde_json::json!(module_engine_core::GameProject::empty());
            let original = serde_json::to_vec_pretty(&input).unwrap();
            let legacy_copy = full.join(file);
            std::fs::write(&legacy_copy, &original).unwrap();
            let legacy = module_engine_project::inspect_legacy_document(&original).unwrap();
            crate::distribution::write_full_manifest(&full, &legacy).unwrap();
            let migrated = migrated_root.join(file);
            let (_, report) = crate::workspace_files::migrate_copy(
                &legacy_copy,
                &migrated,
                crate::engine_profiles::ProfileKind::Neutral,
            )
            .unwrap();
            assert_eq!(report.source_schema, 3);
            let document = project::read(&migrated).unwrap();
            let archived = make_node(
                "archived-world",
                ModuleRegistry::builtin()
                    .world_module_for_kind(initial)
                    .unwrap(),
                "Archived",
                [0., 0.],
                serde_json::json!({}),
            );
            let unbound = std::fs::read(&migrated).unwrap();
            let old_lock = document.engine_lock.clone();
            let old_versions = document.module_versions.clone();
            let mut editor = Editor::new(document, migrated.clone());
            assert!(editor.can_author_engine());
            assert_eq!(editor.runtime.as_ref().unwrap().world_kind(), initial);
            assert!(editor.load(), "{}", editor.status);
            assert!(editor.save(), "{}", editor.status);
            assert_eq!(std::fs::read(&migrated).unwrap(), unbound);
            assert_eq!(editor.document.engine_lock, old_lock);
            assert_eq!(editor.document.module_versions, old_versions);
            // The wired world still determines the selection before the preview exists.
            editor.document.root.nodes.insert(0, archived.clone());
            editor.runtime = None;
            let renderer = editor
                .document
                .root
                .nodes
                .iter()
                .find(|n| n.module == "render.software3d")
                .unwrap()
                .clone();
            let source = editor.document.custom_sources.clone();
            editor.switch_world(target);
            assert_eq!(editor.runtime.as_ref().unwrap().world_kind(), target);
            assert_eq!(editor.document.root.nodes[0], archived);
            assert_eq!(
                *editor
                    .document
                    .root
                    .nodes
                    .iter()
                    .find(|n| n.module == "render.software3d")
                    .unwrap(),
                renderer
            );
            assert_eq!(editor.document.custom_sources, source);
            assert!(editor.save(), "{}", editor.status);
            assert!(editor.load(), "{}", editor.status);
            assert_eq!(editor.runtime.as_ref().unwrap().world_kind(), target);
            assert!(
                module_engine_project::EngineProfile::from_document(&editor.document)
                    .unwrap()
                    .has_world_store_binding()
            );
            assert_eq!(std::fs::read(legacy_copy).unwrap(), original);
            assert_eq!(std::fs::read(archive).unwrap(), archived_bytes);
            println!(
                "Migrated {file} from v{} to v{} and switched {initial:?} to {target:?}; the original bytes match.",
                report.source_schema, report.target_schema
            );
        }
    }

    #[test]
    fn world_binding_reopens_and_controls_headless_host() {
        use module_engine_host::{GameHost, HostOptions, RenderMode};
        for (initial, target) in [
            (WorldKind::Objects, WorldKind::Ecs),
            (WorldKind::Ecs, WorldKind::Objects),
        ] {
            let mut document = demo_document(initial);
            document.root.nodes.truncate(4);
            document.root.edges.truncate(3);
            document.custom_sources.clear();
            document.game = Some(module_engine_core::GameProject::empty());
            let mut archived = document.root.nodes[0].clone();
            archived.id = "disconnected".into();
            document.root.nodes.insert(0, archived);
            let (fixture, mut editor) = isolated_editor(document);
            let root = fixture.path();
            let path = root.join("world.json");
            crate::engine_profiles::finish_template(
                &mut editor.document,
                crate::engine_profiles::ProfileKind::Neutral,
                root,
            )
            .unwrap();
            project::save(&path, &editor.document).unwrap();
            editor.path = path.to_string_lossy().into();
            assert!(editor.load(), "{}", editor.status);
            let before = std::fs::read(&path).unwrap();
            let old_pins = editor.document.module_versions.clone();
            editor.switch_world(initial);
            assert!(editor.save(), "{}", editor.status);
            assert_eq!(std::fs::read(&path).unwrap(), before);

            editor.switch_world(target);
            assert!(editor.save(), "{}", editor.status);
            assert!(editor.load(), "{}", editor.status);
            let composition = crate::host::composition_at(root).unwrap();
            assert_eq!(editor.runtime.as_ref().unwrap().world_kind(), target);
            assert_eq!(editor.document.module_versions, old_pins);
            assert_eq!(editor.document.root.nodes[0].id, "disconnected");
            let play = crate::game_host::new_at(editor.document.clone(), root, root, None, initial)
                .unwrap();
            assert_eq!(play.session.world_kind(), target);
            let options = |node: &str| HostOptions {
                asset_root: root.into(),
                backend_root: None,
                compile_root: None,
                render: RenderMode::Headless {
                    world_node: node.into(),
                },
                services: Default::default(),
                services_enabled: false,
                script_runtimes: Default::default(),
            };
            let host = GameHost::build(
                editor.document.clone(),
                composition.clone(),
                options("world"),
                None,
            )
            .unwrap();
            assert_eq!(host.session.world_kind(), target);
            let failure = GameHost::build(
                editor.document.clone(),
                composition.clone(),
                options("disconnected"),
                None,
            )
            .err()
            .expect("the explicit binding may not use another world");
            assert_eq!(
                failure,
                "World input world.store@1 is connected to 'world', not 'disconnected'"
            );
            let passed = std::fs::read(&path).unwrap();
            assert_eq!(project::read(&path).unwrap(), editor.document);
            let published =
                crate::engine_profiles::update_contracts(&editor.document, root).unwrap();
            assert!(
                module_engine_project::EngineProfile::from_document(&published)
                    .unwrap()
                    .has_world_store_binding()
            );
            assert_eq!(
                crate::game_host::selected_world_kind(&published, &composition.modules).unwrap(),
                target
            );

            let profile =
                module_engine_project::EngineProfile::from_document(&editor.document).unwrap();
            let inactive = composition.modules.world_module_for_kind(initial).unwrap();
            editor
                .document
                .module_versions
                .insert(inactive.into(), "unavailable-version".into());
            composition
                .capture_lock(
                    &editor.document,
                    profile.identity,
                    editor.document.engine_lock.as_ref().unwrap().sdk.clone(),
                )
                .unwrap()
                .apply_to(&mut editor.document);
            let conflicting = editor.document.clone();
            editor.switch_world(initial);
            assert!(editor.status.contains(&format!(
                "Required module '{inactive}' pins 'unavailable-version'"
            )));
            assert_eq!(editor.document, conflicting);
            assert_eq!(editor.runtime.as_ref().unwrap().world_kind(), target);
            assert_eq!(std::fs::read(&path).unwrap(), passed);
            if let Some(output) = std::env::var_os("MODULE_ENGINE_WORLD_BINDING_EVIDENCE") {
                let folder = PathBuf::from(output).join(format!("{initial:?}-to-{target:?}"));
                std::fs::create_dir_all(&folder).unwrap();
                std::fs::write(folder.join("unbound.json"), &before).unwrap();
                std::fs::write(folder.join("bound.json"), &passed).unwrap();
                std::fs::write(folder.join("headless-rejected.txt"), &failure).unwrap();
            }
        }
    }

    #[test]
    fn world_binding_archived_profile_preserves_author_bytes() {
        let source =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/modular-animation/p0");
        let source_project = source.join("project.json");
        let original = std::fs::read(&source_project).unwrap();
        let authored = module_engine_project::read_project_source(&source_project)
            .unwrap()
            .document;
        let (fixture, _) = isolated_editor(demo_document(WorldKind::Ecs));
        let root = fixture.path();
        let path = root.join("project.json");
        std::fs::write(&path, &original).unwrap();
        let game = authored.game.as_ref().unwrap();
        let scenes: Vec<_> = game
            .scene_assets
            .values()
            .map(|binding| {
                let relative = Path::new(&binding.path);
                let dest = root.join(relative);
                let bytes = std::fs::read(source.join(relative)).unwrap();
                std::fs::create_dir_all(dest.parent().unwrap()).unwrap();
                std::fs::write(&dest, &bytes).unwrap();
                (dest, bytes)
            })
            .collect();
        let loaded = project::read_with_source_state(&path).unwrap();
        assert!(
            !module_engine_project::EngineProfile::from_document(&loaded.document)
                .unwrap()
                .has_world_store_binding()
        );
        project::save_with_source_state(&path, &loaded.document, &loaded.files).unwrap();
        let reopened = project::read(&path).unwrap();
        assert_eq!(reopened.engine_lock, authored.engine_lock);
        assert_eq!(reopened.module_versions, authored.module_versions);
        let saved = std::fs::read(&path).unwrap();
        assert_eq!(saved, original);
        for (file, bytes) in scenes {
            assert_eq!(std::fs::read(&file).unwrap(), bytes);
        }
        if let Some(output) = std::env::var_os("MODULE_ENGINE_WORLD_BINDING_EVIDENCE") {
            let folder = PathBuf::from(output).join("archived-format-4");
            std::fs::create_dir_all(&folder).unwrap();
            std::fs::write(folder.join("before.json"), original).unwrap();
            std::fs::write(folder.join("after.json"), saved).unwrap();
        }
    }
    #[test]
    fn file_apply_module_bindings_keeps_the_project_and_running_preview() {
        let mut document = demo_document(WorldKind::Objects);
        document.game = Some(module_engine_core::GameProject::empty());
        let (fixture, mut editor) = isolated_editor(document);
        let root = fixture.path();
        let path = root.join("world.json");
        crate::engine_profiles::finish_template(
            &mut editor.document,
            crate::engine_profiles::ProfileKind::Neutral,
            root,
        )
        .unwrap();
        project::save(&path, &editor.document).unwrap();
        editor.path = path.to_string_lossy().into();
        assert!(editor.load(), "{}", editor.status);
        editor.switch_world(WorldKind::Ecs);
        assert!(editor.save(), "{}", editor.status);

        let before = editor.document.clone();
        let author_bytes = std::fs::read(&path).unwrap();
        let runtime = editor.runtime.as_ref().unwrap();
        let live = runtime.objects().unwrap();
        let pixels = runtime.render(64, 48, Camera::default()).unwrap().rgba;
        let mut world_version = before.clone();
        world_version.engine_profile.as_mut().unwrap()["bindings"]["world_store"] =
            serde_json::json!("world.store@2");
        let mut frame_provider = before.clone();
        let renderer = frame_provider
            .root
            .nodes
            .iter_mut()
            .find(|node| node.id == "renderer")
            .unwrap();
        renderer.module = "scalar.value".into();
        renderer.params = serde_json::json!({"value": 1});
        renderer.subgraph = None;
        let mut world_parameters = before.clone();
        world_parameters.root.nodes[0].params = serde_json::json!({"unknown": true});
        let mut missing_world = before.clone();
        missing_world.root.nodes[0].module = "fixture.world".into();
        let mut missing_renderer = frame_provider.clone();
        missing_renderer
            .root
            .nodes
            .iter_mut()
            .find(|node| node.id == "renderer")
            .unwrap()
            .module = "fixture.renderer".into();
        let mut renderer_parameters = before.clone();
        renderer_parameters
            .root
            .nodes
            .iter_mut()
            .find(|node| node.id == "renderer")
            .unwrap()
            .params = serde_json::json!({"unexpected":true});
        let mut missing_scalar = before.clone();
        missing_scalar.custom_sources.remove("speed");
        let mut nested_renderer = before.clone();
        nested_renderer
            .root
            .nodes
            .iter_mut()
            .find(|node| node.id == "renderer")
            .unwrap()
            .subgraph
            .as_mut()
            .unwrap()
            .nodes
            .iter_mut()
            .find(|node| node.module == "render.rasterize")
            .unwrap()
            .params = serde_json::json!({"unexpected":true});
        let mut replacement_renderer = before.clone();
        let mut alternative = nested_renderer
            .root
            .nodes
            .iter()
            .find(|node| node.id == "renderer")
            .unwrap()
            .clone();
        alternative.id = "other-renderer".into();
        replacement_renderer.root.nodes.push(alternative);
        for edge in &mut replacement_renderer.root.edges {
            if edge.from_node == "renderer" {
                edge.from_node = "other-renderer".into();
            }
            if edge.to_node == "renderer" {
                edge.to_node = "other-renderer".into();
            }
        }
        let mut post_effect = before.clone();
        let mut manifest = module_engine_vulkan::custom_compute_manifest();
        manifest.inputs.clear();
        let renderer = post_effect
            .root
            .nodes
            .iter_mut()
            .find(|node| node.id == "renderer")
            .unwrap();
        renderer.module = "render.vulkan".into();
        renderer.subgraph = Some(Box::new(Graph {
            nodes: vec![make_node(
                "effect",
                "gpu.custom",
                "Effect",
                [0.; 2],
                serde_json::json!({
                    "manifest": manifest, "post_effect_package": {"id":"fixture","version":"1.0.0"}
                }),
            )],
            edges: vec![],
        }));
        let mut pose_provider = before.clone();
        let mut pose_game = module_engine_core::GameProject::empty();
        pose_game.scenes.get_mut("empty").unwrap().objects.push(
            module_engine_core::AuthoredObject {
                object: live
                    .iter()
                    .find(|object| object.parent.is_none())
                    .unwrap()
                    .clone(),
                name: Default::default(),
                prefab: None,
                components: BTreeMap::from([(
                    "mesh".into(),
                    serde_json::json!({
                        "path":"models/fixture.glb",
                        "animation":{"solver":{"id":"fixture.missing-pose","version":7}}
                    }),
                )]),
                overrides: Default::default(),
                references: Default::default(),
            },
        );
        pose_provider.game = Some(pose_game);
        let mut missing_source = before.clone();
        let mut script_game = module_engine_core::GameProject::empty();
        script_game.execution = serde_json::from_value(serde_json::json!({
            "resources":[
                {"name":"world","data_type":"GameWorld","external":true},
                {"name":"input","data_type":"GameInput","external":true},
                {"name":"events","data_type":"GameEvents","external":true}
            ],
            "stages":[{"name":"Update","nodes":[{
                "id":"controller","module":"custom.rust.update",
                "params":{"source_id":"missing-controller"},
                "bindings":{"world":"world","input":"input","events":"events"}
            }]}]
        }))
        .unwrap();
        missing_source.game = Some(script_game);
        for (candidate, diagnostic) in [
            (
                world_version,
                "World input requires world.store@1, saved binding is 'world.store@2'",
            ),
            (
                frame_provider,
                "Input 'viewport.frame' requires a registered renderer, got 'scalar.value'",
            ),
            (world_parameters, "Input 'extract.world' (world.store@1)"),
            (
                missing_world,
                "Input 'extract.world' (world.store@1): Module 'fixture.world' has no installed World provider",
            ),
            (
                missing_renderer,
                "Input 'viewport.frame' requires a registered renderer, got 'fixture.renderer'",
            ),
            (
                renderer_parameters,
                "Input 'viewport.frame' from 'renderer'",
            ),
            (nested_renderer, "Input 'viewport.frame' from 'renderer'"),
            (
                replacement_renderer,
                "Input 'viewport.frame' from 'other-renderer'",
            ),
            (
                missing_scalar,
                "Input 'speed.source_id': Rust source 'speed' is missing",
            ),
            (
                post_effect,
                "Pass 'effect': Input 'color' expects hdr_linear / rgba32float",
            ),
            (
                pose_provider,
                "input 'mesh.animation': Unavailable animation.pose@1 solver 'fixture.missing-pose' version 7",
            ),
            (
                missing_source,
                "script.runtime@1: Update system 'controller': source 'missing-controller' is missing",
            ),
        ] {
            let draft = serde_json::to_string(&candidate).unwrap();
            editor.json_draft = draft.clone();
            editor.json_dirty = true;
            assert!(!editor.apply_json(), "File Apply accepted {diagnostic}");
            assert!(editor.status.contains(diagnostic), "{}", editor.status);
            assert!(!editor.save(), "Save accepted {diagnostic}");
            assert!(editor.status.contains(diagnostic), "{}", editor.status);
            assert_eq!(editor.document, before);
            assert_eq!(std::fs::read(&path).unwrap(), author_bytes);
            assert!(editor.json_dirty);
            assert_eq!(editor.json_draft, draft);
            let runtime = editor.runtime.as_ref().unwrap();
            assert_eq!(runtime.world_kind(), WorldKind::Ecs);
            assert_eq!(runtime.objects().unwrap(), live);
            assert_eq!(
                runtime.render(64, 48, Camera::default()).unwrap().rgba,
                pixels
            );
            println!(
                "File Apply and Save refused {diagnostic} and preserved project bytes and preview pixels"
            );
        }
        let mut valid = before;
        valid.name = "Accepted JSON edit".into();
        editor.json_draft = serde_json::to_string(&valid).unwrap();
        assert!(editor.apply_json(), "{}", editor.status);
        assert_eq!(editor.document, valid);
        assert!(!editor.json_dirty);

        let mut incomplete = valid;
        incomplete
            .root
            .edges
            .retain(|edge| edge.to_node != "viewport");
        editor.json_draft = serde_json::to_string(&incomplete).unwrap();
        editor.json_dirty = true;
        assert!(editor.apply_json(), "{}", editor.status);
        assert_eq!(editor.document, incomplete);
    }

    #[test]
    fn rejected_history_target_keeps_cursor_document_and_reason_in_both_directions() {
        let (_sources, mut editor) = isolated_editor(demo_document(WorldKind::Objects));
        let current = editor.document.clone();
        let mut stale = current.clone();
        let mut unavailable = module_engine_core::GameProject::empty();
        unavailable.scenes.clear();
        stale.game = Some(unavailable);
        // Model an entry that does not meet the current composition's rules.
        let reason = editor
            .validate_candidate(&stale, editor.can_author_engine())
            .unwrap_err();
        editor.validate_asset_restore(&stale).unwrap();
        for forward in [false, true] {
            editor.history = if forward {
                let mut history = SnapshotHistory::new(current.clone(), 3);
                history.record("Unavailable", &stale);
                history.undo().unwrap();
                history
            } else {
                let mut history = SnapshotHistory::new(stale.clone(), 3);
                history.record("Current", &current);
                history
            };
            editor.history_dirty = false;
            let cursor = editor.history.cursor();
            let id = editor.history.current_id();
            let revision = editor.document_revision;
            if forward {
                editor.redo();
            } else {
                editor.undo();
            }
            assert_eq!(editor.status, reason);
            assert_eq!(editor.history.cursor(), cursor);
            assert_eq!(editor.history.current_id(), id);
            assert_eq!(editor.history.current(), &current);
            assert_eq!(editor.document, current);
            assert_eq!(editor.document_revision, revision);
        }
    }

    #[test]
    fn ambiguous_draft_file_cannot_apply_or_stage_a_save() {
        let (_sources, mut editor) = isolated_editor(demo_document(WorldKind::Objects));
        let before = editor.document.clone();
        let mut allowed = before.clone();
        allowed.asset_manifest =
            serde_json::to_value(module_engine_project::AssetManifest::default()).unwrap();
        let draft = serde_json::to_string(&allowed).unwrap().replacen(
            r#""assets":{}"#,
            r#""assets":null,"\u0061ssets":{}"#,
            1,
        );
        assert!(draft.contains(r#""assets":null"#));
        // The previous permissive decoder silently chose the second map.
        let collapsed: GraphDocument = serde_json::from_str(&draft).unwrap();
        assert_eq!(collapsed, allowed);
        editor.validate_file_bindings(&collapsed).unwrap();
        editor.json_draft = draft.clone();
        editor.json_dirty = true;
        let status = editor.file_operation_candidate().unwrap_err();
        assert!(status.contains("Duplicate JSON key 'assets'"), "{status}");
        assert!(!editor.apply_json());
        assert!(
            editor.status.contains("Duplicate JSON key 'assets'"),
            "{}",
            editor.status
        );
        assert!(editor.json_dirty);
        assert_eq!(editor.json_draft, draft);
        assert_eq!(editor.document, before);
    }

    #[test]
    fn applying_invalid_json_does_not_replace_model_or_draft() {
        let (_sources, mut editor) = isolated_editor(demo_document(WorldKind::Objects));
        let before = editor.document.clone();
        editor.json_draft = "{ incomplete".into();
        editor.json_dirty = true;
        assert!(!editor.apply_json());
        assert_eq!(editor.document, before);
        assert_eq!(editor.json_draft, "{ incomplete");
        let mut typo = serde_json::to_value(&before).unwrap();
        typo["root"]["nodes"][0]["param"] = serde_json::json!({"typo":true});
        editor.json_draft = serde_json::to_string(&typo).unwrap();
        assert!(!editor.apply_json());
        assert_eq!(editor.document, before);
    }

    #[test]
    fn file_draft_is_resolved_before_other_views_edit_the_document() {
        let (_sources, mut editor) = isolated_editor(demo_document(WorldKind::Objects));
        let mut draft = editor.document.clone();
        draft.name = "From file".into();
        editor.json_draft = serde_json::to_string(&draft).unwrap();
        editor.json_dirty = true;
        let count = editor.document.root.nodes.len();
        editor.add_node("scalar.value");
        assert_eq!(editor.document.root.nodes.len(), count);
        editor.switch_world(WorldKind::Ecs);
        assert_eq!(
            editor.runtime.as_ref().unwrap().world_kind(),
            WorldKind::Objects
        );
        editor.tab = Tab::Graph;
        editor.finish_tab_change(Tab::File);
        assert_eq!(editor.document.name, "From file");
        assert!(!editor.json_dirty);
        editor.switch_world(WorldKind::Ecs);
        assert!(editor.json_draft.contains("world.ecs"));
        assert!(editor.apply_json());
        assert_eq!(
            editor.runtime.as_ref().unwrap().world_kind(),
            WorldKind::Ecs
        );

        editor.json_draft = "invalid JSON".into();
        editor.json_dirty = true;
        editor.tab = Tab::Custom;
        editor.finish_tab_change(Tab::File);
        assert!(editor.tab == Tab::File);
        assert_eq!(editor.json_draft, "invalid JSON");
        editor.discard_json_draft();
        assert!(!editor.json_dirty);
        assert_eq!(
            serde_json::from_str::<GraphDocument>(&editor.json_draft).unwrap(),
            editor.document
        );
    }

    #[test]
    fn custom_layout_and_literal_edits_survive_document_roundtrip() {
        let (_sources, mut editor) = isolated_editor(demo_document(WorldKind::Objects));
        let id = editor
            .program
            .as_ref()
            .unwrap()
            .nodes()
            .iter()
            .find(|n| matches!(n.kind, CodeNodeKind::Number { .. }))
            .unwrap()
            .id
            .clone();
        editor.code_actions(vec![CanvasAction::Move(id.clone(), [241.0, 362.0])]);
        editor.code_canvas.selected = Some(id.clone());
        editor
            .program
            .as_mut()
            .unwrap()
            .set_number(&id, 0.45)
            .unwrap();
        editor.sync_program_source(false);
        assert_eq!(editor.code_canvas.selected.as_deref(), Some(id.as_str()));
        assert!(editor.document.custom_sources["speed"].contains("0.45"));
        assert!(Runtime::from_document(&editor.document, &editor.registry).is_ok());
        let reloaded = Editor::new(
            serde_json::from_str(&serde_json::to_string(&editor.document).unwrap()).unwrap(),
            editor.path.clone().into(),
        );
        assert_eq!(reloaded.code_positions[&id], [241.0, 362.0]);
        assert_eq!(
            reloaded.program.unwrap().source(),
            editor.document.custom_sources["speed"]
        );
        editor.code_canvas.pending = Some((id, "value".into()));
        editor.document.custom_sources.insert(
            "speed".into(),
            "fn speed(time:f64, base:f64)->f64 { time + base }".into(),
        );
        editor.parse_custom();
        assert!(editor.code_canvas.pending.is_none());
    }

    #[test]
    fn editing_two_sources_then_switching_tabs_compiles_each_correct_source() {
        module_engine_script::requires_offline_sdk!();
        let (_sources, mut editor) = isolated_editor(demo_document(WorldKind::Objects));
        for id in ["a", "b"] {
            editor.document.root.nodes.push(make_node(
                id,
                "custom.rust.update",
                id,
                [0., 0.],
                serde_json::json!({"source_id":id}),
            ));
            editor.document.custom_sources.insert(id.into(),format!("fn update(ctx: &mut ScriptContext) {{ /* {id} edited */ ctx.enable_render_pass(\"ao\", true); }}"));
            editor.rust_edits.insert(id.into(), 0.);
        }
        editor.current_source = "speed".into();
        editor.last_tick = 1.;
        editor.poll_candidates();
        assert!(editor.scripts.pending("a") && editor.scripts.pending("b"));
        assert!(!editor.scripts.pending("speed"));
        // Allow cold worker compilation and Cargo package-cache lock waits.
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(180);
        while editor.scripts.pending("a") || editor.scripts.pending("b") {
            assert!(
                std::time::Instant::now() < deadline,
                "Compilation did not complete"
            );
            std::thread::sleep(std::time::Duration::from_millis(20));
            editor.scripts.poll(&editor.document, &editor.registry);
        }
        for id in ["a", "b"] {
            assert_eq!(
                editor.scripts.active_source(id),
                Some(editor.document.custom_sources[id].as_str()),
                "{:?}",
                editor.scripts.errors
            );
        }
    }

    #[test]
    fn removing_game_in_json_preserves_the_accepted_scene_and_history() {
        let mut document = demo_document(WorldKind::Objects);
        document.game = Some(module_engine_core::GameProject::empty());
        let (_sources, mut editor) = isolated_editor(document);
        let before = editor.document.clone();
        let history = (editor.history.current_id(), editor.history.entries().len());
        let mut candidate = before.clone();
        candidate.game = None;
        // A Full module tool must obey the same invariant as the JSON editor.
        assert!(
            editor
                .validate_candidate(&candidate, true)
                .unwrap_err()
                .contains("missing game section")
        );
        editor.json_draft = serde_json::to_string(&candidate).unwrap();
        editor.json_dirty = true;
        assert!(!editor.apply_json());
        assert!(
            editor.status.contains("missing game section"),
            "{}",
            editor.status
        );
        assert_eq!(editor.document, before);
        assert_eq!(
            (editor.history.current_id(), editor.history.entries().len()),
            history
        );
        assert!(editor.json_dirty);
    }

    #[test]
    fn graph_preview_never_runs_a_second_simulation() {
        let (_sources, mut editor) = isolated_editor(demo_document(WorldKind::Objects));
        let before = editor.runtime.as_ref().unwrap().snapshot();
        editor.playing = true;
        editor.tick_simulation(1. / 60.);
        assert!(!editor.playing);
        assert!(!editor.game_workbench.has_game_host());
        assert_eq!(editor.runtime.as_ref().unwrap().snapshot(), before);
    }
    #[test]
    fn mixed_gpu_node_and_wire_deletion_cleans_controls_and_is_one_authored_undo() {
        let document = crate::host::gpu_document(WorldKind::Objects, RenderPath::Deferred);
        let mut editor = Editor::new(
            document,
            project::source_root().join("unused-mixed-ui-test.json"),
        );
        editor.graph_path = vec![
            editor
                .document
                .root
                .nodes
                .iter()
                .position(|n| n.id == "renderer")
                .unwrap(),
        ];
        let original = editor.document.clone();
        let wire = editor
            .graph()
            .edges
            .iter()
            .position(|e| e.from_node == "encode")
            .unwrap();
        let history = editor.history.entries().len();
        editor.engine_actions(vec![CanvasAction::DeleteSelection {
            nodes: vec!["aa".into(), "ao".into()],
            edges: vec![wire],
        }]);
        assert!(
            !editor
                .graph()
                .nodes
                .iter()
                .any(|n| n.id == "aa" || n.id == "ao")
        );
        assert_eq!(editor.history.entries().len(), history + 1);
        let after = editor.document.clone();
        editor.undo();
        assert_eq!(editor.document, original);
        editor.redo();
        assert_eq!(editor.document, after);
    }
    #[test]
    fn context_add_is_one_undo_at_the_requested_position() {
        let document = demo_document(WorldKind::Objects);
        let mut editor = Editor::new(
            document,
            project::source_root().join("unused-context-add.json"),
        );
        let before = editor.document.clone();
        let history = editor.history.entries().len();
        editor.engine_actions(vec![CanvasAction::Add(
            "scalar.value".into(),
            [2000., 3000.],
        )]);
        let id = editor.graph_canvas.selected.clone().unwrap();
        assert_eq!(
            editor
                .graph()
                .nodes
                .iter()
                .find(|n| n.id == id)
                .unwrap()
                .position,
            [2000., 3000.]
        );
        assert_eq!(editor.history.entries().len(), history + 1);
        editor.undo();
        assert_eq!(editor.document, before);
    }
    #[test]
    fn explicitly_selected_incident_wire_is_not_recreated_by_node_bypass() {
        let document = crate::host::gpu_document(WorldKind::Objects, RenderPath::Forward);
        let mut editor = Editor::new(
            document,
            project::source_root().join("unused-incident-delete.json"),
        );
        editor.graph_path = vec![
            editor
                .document
                .root
                .nodes
                .iter()
                .position(|n| n.id == "renderer")
                .unwrap(),
        ];
        let before = editor.document.clone();
        let index = editor
            .graph()
            .edges
            .iter()
            .position(|e| e.from_node == "aa" && e.to_node == "encode")
            .unwrap();
        editor.engine_actions(vec![CanvasAction::DeleteSelection {
            nodes: vec!["aa".into()],
            edges: vec![index],
        }]);
        assert!(!editor.graph().edges.iter().any(|e| e.to_node == "encode"));
        editor.undo();
        assert_eq!(editor.document, before);
    }
}
