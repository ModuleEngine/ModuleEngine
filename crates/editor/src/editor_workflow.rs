//! Menu commands, guarded project transitions and asynchronous file operations.
//! The same dispatch path serves menu items, toolbar controls and shortcuts.
use super::*;
use crate::assets_ui::BrowserAction;
use crate::{native_dialogs, workspace_files};
use eframe::egui::{Key, Modifiers};
use module_engine_project::{
    AssetImporter, AssetManifest, AssetOperation, AssetOperationRecord, AssetWorkspace,
    DeletePolicy, asset_type_for_extension,
};
use serde::{Deserialize, Serialize};
use std::{
    fs,
    path::Path,
    process::{Command as ProcessCommand, Stdio},
    sync::mpsc,
    time::{Instant, SystemTime, UNIX_EPOCH},
};

#[cfg(feature = "verification")]
#[path = "material_verification.rs"]
pub(crate) mod material_verification;

#[cfg(feature = "verification")]
#[path = "material_draft_capture.rs"]
mod material_draft_capture;
#[path = "dialogs/new_project.rs"]
mod new_project_dialog;
#[path = "dialogs/report.rs"]
mod report_dialog;
#[path = "dialogs/unsaved.rs"]
mod unsaved_dialog;

#[cfg(feature = "verification")]
#[path = "v050_capture.rs"]
mod v050_capture;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Command {
    NewEmpty,
    UpdateEngineContracts,
    Open,
    Save,
    SaveAs,
    Import,
    ExportPlayer,
    ExportTeam,
    ExportSource,
    Check,
    Undo,
    Redo,
    History,
    Diagnostics,
    ProjectSettings,
    SaveLayout,
    LoadLayout,
    ResetLayout,
    PlayPause,
    Restart,
    Stop,
    Quit,
}
#[derive(Clone, Copy, Debug)]
enum ExportKind {
    Player,
    Team,
    Source,
}
impl ExportKind {
    fn argument(self) -> &'static str {
        match self {
            Self::Player => "--export-game",
            Self::Team => "--export-team",
            Self::Source => "--export",
        }
    }
}
#[derive(Clone, Debug)]
enum Action {
    Asset(BrowserAction),
    Scene(module_engine_project::SceneSourceEdit),
    Open,
    OpenPath(PathBuf),
    New(workspace_files::ProjectTemplate),
    Quit,
    Export(ExportKind),
    Check,
}
#[derive(Clone, Copy, Debug)]
enum DialogPurpose {
    Open,
    SaveAs,
    New(workspace_files::ProjectTemplate),
    Export(ExportKind),
}
enum Outcome {
    Asset(Box<AssetOperation>),
    Dialog(DialogPurpose, Option<PathBuf>),
    Saved(Box<workspace_files::SavedProject>),
    Report(String),
}
struct Job {
    title: String,
    started: Instant,
    receiver: mpsc::Receiver<Result<Outcome, String>>,
    material_apply: Option<(String, String)>,
}
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
struct RecentProjects {
    version: u32,
    paths: Vec<PathBuf>,
}
impl RecentProjects {
    fn remember(&mut self, path: &Path) {
        let Ok(path) = path.canonicalize() else {
            return;
        };
        self.version = 1;
        self.paths.retain(|p| !same_path(p, &path));
        self.paths.insert(0, path);
        self.paths.truncate(12);
    }
}
fn same_path(a: &Path, b: &Path) -> bool {
    if cfg!(windows) {
        a.to_string_lossy()
            .eq_ignore_ascii_case(&b.to_string_lossy())
    } else {
        a == b
    }
}

pub struct Workflow {
    pub(super) workspace_dialog: Option<super::workspaces::WorkspaceDialog>,
    saved: GraphDocument,
    recent: RecentProjects,
    recent_path: Option<PathBuf>,
    guard: Option<Action>,
    job: Option<Job>,
    allow_close: bool,
    new_uses_saved: bool,
    new_engine_choice: crate::engine_profiles::EngineChoice,
    new_project_dialog: Option<new_project_dialog::NewProjectDialog>,
    new_project_name: Option<String>,
    report: String,
    show_report: bool,
    review_custom_permission: bool,
    pub(super) command_targets: BTreeMap<String, egui::Rect>,
    menu_rects: BTreeMap<String, egui::Rect>,
    #[cfg(feature = "verification")]
    capture_menu: Option<String>,
    #[cfg(feature = "verification")]
    capture_material: Option<MaterialCapture>,
    #[cfg(feature = "verification")]
    capture_roughness_edit: bool,
    #[cfg(feature = "verification")]
    capture_roughness_apply: bool,
    #[cfg(feature = "verification")]
    material_matrix: Option<material_draft_capture::MaterialMatrix>,
    #[cfg(feature = "verification")]
    v050: Option<v050_capture::Capture>,
    asset_history: BTreeMap<u64, AssetOperationRecord>,
    #[cfg(test)]
    picker_result: Option<Result<Option<PathBuf>, String>>,
    #[cfg(test)]
    picker_requests: Vec<(DialogPurpose, PathBuf)>,
}

#[cfg(feature = "verification")]
enum MaterialCapture {
    Before,
    Tile,
    PressTile(egui::Pos2),
    ReleaseTile(egui::Pos2),
    Opened,
    Drag {
        start: egui::Pos2,
        value: f64,
        step: u8,
    },
    Edited(f64),
    Apply(egui::Rect, f64),
    Applied(f64),
    OpenFileMenu,
    CheckFileMenu,
    CloseFileMenu,
    Settled,
    Transitioned,
}

impl Workflow {
    pub fn new(document: GraphDocument) -> Self {
        Self {
            workspace_dialog: None,
            saved: document,
            recent: RecentProjects::default(),
            recent_path: None,
            guard: None,
            job: None,
            allow_close: false,
            new_uses_saved: false,
            new_engine_choice: Default::default(),
            new_project_dialog: None,
            new_project_name: None,
            report: String::new(),
            show_report: false,
            review_custom_permission: false,
            command_targets: BTreeMap::new(),
            menu_rects: BTreeMap::new(),
            #[cfg(feature = "verification")]
            capture_menu: if std::env::var_os("EFRAME_SCREENSHOT_TO").is_some()
                || std::env::var_os("MODULE_ENGINE_UI_SCREENSHOT_TO").is_some()
            {
                std::env::var("MODULE_ENGINE_CAPTURE_MENU").ok()
            } else {
                None
            },
            #[cfg(feature = "verification")]
            capture_material: if std::env::var_os("MODULE_ENGINE_UI_SCREENSHOT_TO").is_some() {
                match std::env::var("MODULE_ENGINE_CAPTURE_MATERIAL").as_deref() {
                    Ok("before") => Some(MaterialCapture::Before),
                    Ok("open" | "edit" | "apply" | "transition") => Some(MaterialCapture::Tile),
                    Ok(mode) if mode.starts_with("matrix-") => Some(MaterialCapture::Tile),
                    _ => None,
                }
            } else {
                None
            },
            #[cfg(feature = "verification")]
            capture_roughness_edit: matches!(
                std::env::var("MODULE_ENGINE_CAPTURE_MATERIAL").as_deref(),
                Ok("edit" | "apply" | "transition")
            ) || std::env::var("MODULE_ENGINE_CAPTURE_MATERIAL")
                .is_ok_and(|mode| mode.starts_with("matrix-")),
            #[cfg(feature = "verification")]
            capture_roughness_apply: std::env::var("MODULE_ENGINE_CAPTURE_MATERIAL").as_deref()
                == Ok("apply"),
            #[cfg(feature = "verification")]
            material_matrix: material_draft_capture::MaterialMatrix::from_env(),
            #[cfg(feature = "verification")]
            v050: v050_capture::Capture::from_env(),
            asset_history: BTreeMap::new(),
            #[cfg(test)]
            picker_result: None,
            #[cfg(test)]
            picker_requests: vec![],
        }
    }
    pub fn blocks_document_edits(&self) -> bool {
        self.job.is_some()
            || self.new_project_dialog.is_some()
            || self.guard.is_some()
            || self.show_report
            || self.review_custom_permission
            || self.workspace_dialog.is_some()
    }
    pub(super) fn has_asset_history(&self) -> bool {
        !self.asset_history.is_empty()
    }
    pub(super) fn rebase_asset_history(
        &mut self,
        before: &serde_json::Value,
        after: &serde_json::Value,
    ) {
        for record in self.asset_history.values_mut() {
            if record.before.asset_manifest == *before {
                record.before.asset_manifest = after.clone();
            }
            if record.after.asset_manifest == *before {
                record.after.asset_manifest = after.clone();
            }
        }
    }
}

impl Editor {
    pub(super) fn initialize_workflow(&mut self) {
        self.prompt_for_new_team_custom();
        if let Some(root) = &self.diagnostic_personal_root {
            self.workflow.recent_path = Some(root.join("editor-recent-projects.json"));
        } else {
            #[cfg(test)]
            {
                self.workflow.recent_path = Some(
                    self.test_personal_settings
                        .path()
                        .join(".user/editor-recent-projects.json"),
                );
            }
            #[cfg(not(test))]
            {
                self.workflow.recent_path = self
                    .distribution
                    .as_ref()
                    .map(|d| d.package_root.join(".user/editor-recent-projects.json"));
            }
        }
        if let Some(path) = &self.workflow.recent_path
            && let Ok(bytes) = fs::read(path)
            && let Ok(mut recent) = serde_json::from_slice::<RecentProjects>(&bytes)
            && recent.version == 1
        {
            recent.paths.truncate(12);
            self.workflow.recent = recent;
        }
        self.remember_project();
    }
    fn remember_project(&mut self) {
        self.workflow.recent.remember(Path::new(&self.path));
        if let Some(path) = &self.workflow.recent_path {
            let result = path
                .parent()
                .ok_or("Recent projects have no parent".to_string())
                .and_then(|p| fs::create_dir_all(p).map_err(|e| e.to_string()))
                .and_then(|_| {
                    serde_json::to_vec_pretty(&self.workflow.recent).map_err(|e| e.to_string())
                })
                .and_then(|bytes| fs::write(path, bytes).map_err(|e| e.to_string()));
            if let Err(error) = result {
                self.status = format!("Project opened; Recent list was not saved: {error}");
            }
        }
    }
    /// The same accepted generation as the unsaved-work guard. A new
    /// document has an in-memory baseline even before its first Save.
    pub(super) fn saved_configuration(&self) -> Result<Option<&GraphDocument>, &str> {
        let state = self.source_files.as_ref().map_err(String::as_str)?;
        Ok(state
            .source_size(&state.project)
            .map(|_| &self.workflow.saved))
    }

    pub(super) fn has_unsaved_work(&self) -> bool {
        self.assets.has_material_drafts() || self.has_non_material_unsaved_work()
    }
    fn has_non_material_unsaved_work(&self) -> bool {
        self.json_dirty
            || self.has_non_material_tool_drafts()
            || self.game_workbench.has_inspector_drafts()
            || self.game_workbench.has_graph_draft()
            || self.document != self.workflow.saved
    }
    fn prepare_file_operation(&mut self) -> Result<(), String> {
        self.file_operation_candidate().map(|_| ())
    }
    /// Stage pending JSON for Save As without crossing the authoring-state
    /// boundary. A cancelled picker or failed publication must retain the draft.
    pub(super) fn file_operation_candidate(&self) -> Result<GraphDocument, String> {
        self.require_resolved_module_tools("saving")?;
        self.candidate_preserving_material_drafts()
    }
    /// Only explicit Material Apply may save accepted author data while other
    /// material drafts remain local. This never serializes those drafts.
    fn candidate_preserving_material_drafts(&self) -> Result<GraphDocument, String> {
        self.require_resolved_non_material_tools("saving")?;
        if self.game_workbench.has_graph_draft() {
            return Err("Apply or discard the Gameplay Systems draft before saving. It is not included in the saved project.".into());
        }
        if self.json_dirty {
            let candidate = self
                .parse_document_draft()
                .map_err(|error| format!("JSON not applied: {error}"))?;
            self.validate_file_bindings(&candidate)?;
            Ok(candidate)
        } else {
            self.validate_candidate(&self.document, self.can_author_engine())?;
            Ok(self.document.clone())
        }
    }
    fn save_workflow(&mut self) -> bool {
        if let Err(error) = self.prepare_file_operation() {
            self.status = error;
            return false;
        }
        if !self.save() {
            return false;
        }
        self.workflow.saved = self.document.clone();
        self.remember_project();
        true
    }
    fn finish_material_attempt(&mut self, attempt: Option<&(String, String)>, accepted: bool) {
        if let Some((id, expected)) = attempt {
            self.assets
                .finish_material_apply(&self.document, id, expected, accepted);
        }
    }
    fn cancel_guard(&mut self) {
        let attempt = match self.workflow.guard.take() {
            Some(Action::Asset(BrowserAction::SaveMaterial { id, bytes, .. })) => {
                Some((id, module_engine_project::hash_bytes(&bytes)))
            }
            _ => None,
        };
        self.finish_material_attempt(attempt.as_ref(), false);
    }
    pub(super) fn discard_material_draft(
        &mut self,
        key: &super::assets_workspace_ui::MaterialDraftKey,
    ) {
        let pending = self.assets.discard_material_draft(key);
        let revoke = matches!((&self.workflow.guard, pending.as_deref()),
            (Some(Action::Asset(BrowserAction::SaveMaterial { id, bytes, .. })), Some(expected))
                if id == &key.1 && module_engine_project::hash_bytes(bytes) == expected);
        if revoke {
            self.cancel_guard();
            self.status = "Material draft discarded; its pending Apply was canceled".into();
        }
    }
    fn save_material_context(&mut self) -> bool {
        let candidate = match self.candidate_preserving_material_drafts() {
            Ok(candidate) => candidate,
            Err(error) => {
                self.status = error;
                return false;
            }
        };
        if !self.save_candidate(candidate) {
            return false;
        }
        self.workflow.saved = self.document.clone();
        self.remember_project();
        true
    }
    fn applying_material(&self) -> bool {
        matches!(
            self.workflow.guard,
            Some(Action::Asset(BrowserAction::SaveMaterial { .. }))
        )
    }
    fn blocking_guard_tools(&self) -> bool {
        if self.applying_material() {
            self.has_non_material_tool_drafts()
        } else {
            self.has_module_tool_drafts()
        }
    }
    pub(super) fn load_workflow(&mut self, path: PathBuf) -> bool {
        let original_path = self.path.clone();
        self.path = path.to_string_lossy().into_owned();
        if !self.load() {
            self.path = original_path;
            return false;
        }
        self.prompt_for_new_team_custom();
        self.workflow.saved = self.document.clone();
        self.workflow.asset_history.clear();
        self.assets.reset();
        self.remember_project();
        true
    }

    fn prompt_for_new_team_custom(&mut self) {
        self.workflow.review_custom_permission = self
            .distribution
            .as_ref()
            .and_then(|distribution| distribution.custom_consent())
            .is_some_and(|consent| consent.choice().is_none());
    }

    fn can_review_custom_permission(&self) -> bool {
        self.distribution
            .as_ref()
            .and_then(|distribution| distribution.custom_consent())
            .is_some_and(|consent| {
                consent.choice() != Some(crate::team_custom_consent::Choice::Allow)
            })
    }

    fn finish_custom_permission(&mut self, choice: crate::team_custom_consent::Choice) {
        self.workflow.review_custom_permission = false;
        if let Err(error) = self.set_custom_permission(choice) {
            self.report_error(error);
        }
    }
    fn request_action(&mut self, action: Action, ctx: &egui::Context) {
        if self.workflow.job.is_some() || self.workflow.guard.is_some() {
            return;
        }
        if matches!(action, Action::New(_)) {
            self.workflow.new_uses_saved = false;
        }
        let unsaved = if matches!(&action, Action::Asset(BrowserAction::SaveMaterial { .. })) {
            self.has_non_material_unsaved_work()
        } else {
            self.has_unsaved_work()
        };
        if unsaved {
            self.workflow.guard = Some(action);
        } else {
            self.perform_action(action, ctx);
        }
    }
    fn perform_action(&mut self, action: Action, ctx: &egui::Context) {
        if matches!(action, Action::Check | Action::Export(_))
            && let Err(error) = self.require_resolved_module_tools("checking or exporting")
        {
            self.report_error(error);
            return;
        }
        match action {
            Action::Asset(action) => self.perform_asset_action(action, ctx),
            Action::Scene(edit) => self.perform_scene_transaction(edit, ctx),
            Action::Open => self.start_dialog(DialogPurpose::Open, ctx),
            Action::OpenPath(path) => {
                if !self.load_workflow(path) {
                    self.report_error(self.status.clone());
                }
            }
            Action::New(template) => {
                self.workflow.new_project_name = None;
                self.workflow.new_project_dialog = Some(new_project_dialog::NewProjectDialog::new(
                    template,
                    self.workflow.new_engine_choice,
                ));
            }
            Action::Quit => {
                self.workflow.allow_close = true;
                ctx.send_viewport_cmd_to(egui::ViewportId::ROOT, egui::ViewportCommand::Close);
            }
            Action::Export(kind) => self.start_dialog(DialogPurpose::Export(kind), ctx),
            Action::Check => self.start_cli("Checking project", "--check", None, ctx),
        }
    }
    fn spawn_job(
        &mut self,
        title: &str,
        ctx: &egui::Context,
        work: impl FnOnce() -> Result<Outcome, String> + Send + 'static,
    ) {
        if self.workflow.job.is_some() {
            return;
        }
        let (sender, receiver) = mpsc::channel();
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(work))
                .unwrap_or_else(|_| Err("The operation failed with an internal error".into()));
            let _ = sender.send(result);
            ctx.request_repaint();
        });
        self.workflow.job = Some(Job {
            title: title.into(),
            started: Instant::now(),
            receiver,
            material_apply: None,
        });
        self.status = title.into();
    }
    fn start_dialog(&mut self, purpose: DialogPurpose, ctx: &egui::Context) {
        let initial = PathBuf::from(&self.path);
        #[cfg(test)]
        {
            // Exercise real menu dispatch/worker completion without a native
            // modal window. The desktop picker has its own acceptance probe.
            self.workflow
                .picker_requests
                .push((purpose, initial.clone()));
            if let Some(result) = self.workflow.picker_result.take() {
                self.spawn_job("Selecting file / folder…", ctx, move || {
                    result.map(|path| Outcome::Dialog(purpose, path))
                });
                return;
            }
        }
        self.spawn_job("Selecting file / folder…", ctx, move || {
            let directory = initial.parent().unwrap_or(Path::new("."));
            let path = match purpose {
                DialogPurpose::Open => native_dialogs::open_project(directory)?,
                DialogPurpose::SaveAs => native_dialogs::save_project(&initial)?,
                DialogPurpose::New(_) => native_dialogs::pick_folder(
                    "New Project — select a new or empty folder",
                    directory,
                )?,
                DialogPurpose::Export(_) => {
                    native_dialogs::pick_folder("Export — select a new or empty folder", directory)?
                }
            };
            Ok(Outcome::Dialog(purpose, path))
        });
    }
    fn complete_dialog(
        &mut self,
        purpose: DialogPurpose,
        path: Option<PathBuf>,
        ctx: &egui::Context,
    ) {
        let Some(path) = path else {
            self.workflow.new_uses_saved = false;
            self.workflow.new_project_name = None;
            self.status =
                "Operation canceled; the current project and its edits remain open".into();
            return;
        };
        let save_candidate = if matches!(purpose, DialogPurpose::SaveAs) {
            match self.file_operation_candidate() {
                Ok(candidate) => Some(candidate),
                Err(error) => {
                    self.report_error(error);
                    return;
                }
            }
        } else {
            None
        };
        if matches!(purpose, DialogPurpose::SaveAs)
            && path
                .canonicalize()
                .ok()
                .zip(Path::new(&self.path).canonicalize().ok())
                .is_some_and(|(a, b)| same_path(&a, &b))
        {
            let candidate = save_candidate.expect("Save As candidate");
            let saved = self
                .source_files
                .as_ref()
                .map_err(Clone::clone)
                .and_then(|state| project::save_with_source_state(&path, &candidate, state));
            match saved {
                Ok(state) => self.source_files = Ok(state),
                Err(error) => {
                    self.report_error(error);
                    return;
                }
            }
            if self.json_dirty || candidate != self.document {
                self.apply_validated_json(candidate);
            }
            self.flush_history();
            self.workflow.saved = self.document.clone();
            self.dirty = false;
            self.status = format!("Saved: {}", self.path);
            self.remember_project();
            return;
        }
        match purpose {
            DialogPurpose::Open => {
                if !self.load_workflow(path) {
                    self.report_error(self.status.clone());
                }
            }
            DialogPurpose::SaveAs | DialogPurpose::New(_) => {
                let Some(distribution) = self.distribution.clone() else {
                    self.report_error("Engine context unavailable".into());
                    return;
                };
                let source = PathBuf::from(&self.path);
                let document = if matches!(purpose, DialogPurpose::SaveAs) {
                    save_candidate.expect("Save As candidate")
                } else if matches!(purpose, DialogPurpose::New(_)) && self.workflow.new_uses_saved {
                    self.workflow.saved.clone()
                } else {
                    self.document.clone()
                };
                self.workflow.new_uses_saved = false;
                let engine_choice = self.workflow.new_engine_choice;
                let project_name = self.workflow.new_project_name.take();
                self.spawn_job("Preparing project and copying assets…", ctx, move || {
                    let saved = match purpose {
                        DialogPurpose::SaveAs => {
                            if path.exists() {
                                workspace_files::save_as_confirmed(
                                    &source,
                                    &path,
                                    &document,
                                    &distribution,
                                )?
                            } else {
                                workspace_files::save_as(&source, &path, &document, &distribution)?
                            }
                        }
                        DialogPurpose::New(template) => {
                            if let Some(name) = project_name {
                                workspace_files::new_project_named_with_choice(
                                    &source,
                                    &path,
                                    &document,
                                    &distribution,
                                    template,
                                    engine_choice,
                                    &name,
                                )?
                            } else {
                                workspace_files::new_project_with_choice(
                                    &source,
                                    &path,
                                    &document,
                                    &distribution,
                                    template,
                                    engine_choice,
                                )?
                            }
                        }
                        _ => unreachable!(),
                    };
                    Ok(Outcome::Saved(Box::new(saved)))
                });
            }
            DialogPurpose::Export(kind) => {
                self.start_cli("Building / exporting…", kind.argument(), Some(path), ctx)
            }
        }
    }
    fn start_cli(
        &mut self,
        title: &str,
        argument: &str,
        destination: Option<PathBuf>,
        ctx: &egui::Context,
    ) {
        let source = PathBuf::from(&self.path);
        let argument = argument.to_owned();
        self.spawn_job(title, ctx, move || {
            let source = source
                .canonicalize()
                .map_err(|e| format!("Save the project before checking/exporting: {e}"))?;
            let root = source.parent().ok_or("Project directory missing")?;
            let id = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_err(|e| e.to_string())?
                .as_nanos();
            let logs = root.join(format!(".work/editor-jobs/{id}"));
            fs::create_dir_all(&logs).map_err(|e| e.to_string())?;
            let stdout = logs.join("stdout.log");
            let stderr = logs.join("stderr.log");
            let mut command =
                ProcessCommand::new(std::env::current_exe().map_err(|e| e.to_string())?);
            command
                .arg(&argument)
                .arg(&source)
                .current_dir(root)
                .stdout(Stdio::from(
                    fs::File::create(&stdout).map_err(|e| e.to_string())?,
                ))
                .stderr(Stdio::from(
                    fs::File::create(&stderr).map_err(|e| e.to_string())?,
                ));
            if let Some(destination) = destination {
                command.arg(destination);
            }
            #[cfg(windows)]
            {
                use std::os::windows::process::CommandExt;
                command.creation_flags(0x0800_0000);
            }
            let status = command
                .status()
                .map_err(|e| format!("Starting tool: {e}"))?;
            let report = format!(
                "{}\n{}\nLogs: {}",
                read_tail(&stdout),
                read_tail(&stderr),
                logs.display()
            );
            if status.success() {
                Ok(Outcome::Report(report))
            } else {
                Err(report)
            }
        });
    }
    pub(super) fn request_asset_action(&mut self, action: BrowserAction, ctx: &egui::Context) {
        if let BrowserAction::Scene { asset, action } = action {
            let Some(id) = self.scene_id_for_asset(&asset) else {
                self.status = "Scene asset is not registered in this project".into();
                return;
            };
            use super::scene_sources::SceneCommand;
            use crate::assets_ui::SceneAssetAction;
            let command = match action {
                SceneAssetAction::Open => SceneCommand::Open(id),
                SceneAssetAction::Duplicate => SceneCommand::Duplicate(id),
                SceneAssetAction::Rename => SceneCommand::Rename(id),
                SceneAssetAction::Move => SceneCommand::Move(id),
                SceneAssetAction::Delete => SceneCommand::Delete(id),
                SceneAssetAction::SetEntry => SceneCommand::SetEntry(id),
            };
            self.request_scene_command(command, ctx);
            return;
        }

        if self.game_workbench.is_play_session()
            || self.playing
            || self.workflow.blocks_document_edits()
        {
            return;
        }
        if let BrowserAction::Move { id, folder } = &action
            && let Some(scene) = self.scene_id_for_asset(id)
        {
            self.request_scene_transaction(
                module_engine_project::SceneSourceEdit::Move {
                    scene,
                    folder: folder.clone(),
                },
                ctx,
            );
            return;
        }
        if matches!(action, BrowserAction::Refresh) {
            self.scene_source_ui.external_error = self
                .source_files
                .as_ref()
                .map_err(Clone::clone)
                .and_then(|state| state.verify(&self.project_asset_root()))
                .err();
            self.assets.invalidate();
            self.game_workbench.invalidate_assets();
            return;
        }
        if matches!(
            action,
            BrowserAction::Preview { .. } | BrowserAction::Select { .. }
        ) {
            return;
        }
        self.cancel_active_scene_gestures();
        self.request_action(Action::Asset(action), ctx);
    }
    pub(super) fn request_scene_transaction(
        &mut self,
        edit: module_engine_project::SceneSourceEdit,
        ctx: &egui::Context,
    ) {
        self.request_action(Action::Scene(edit), ctx);
    }
    fn perform_scene_transaction(
        &mut self,
        edit: module_engine_project::SceneSourceEdit,
        ctx: &egui::Context,
    ) {
        if self.playing || self.game_workbench.is_play_session() {
            self.report_error("Stop Play before changing scene files".into());
            return;
        }
        if !self.save_workflow() {
            self.report_error(self.status.clone());
            return;
        }
        self.flush_history();
        let before = self.document.clone();
        let accepted = self.source_files.clone();
        let root = self.project_asset_root();
        let protected = self.asset_protected_paths();
        let backend = self
            .distribution
            .as_ref()
            .map(|d| d.package_root.clone())
            .unwrap_or_else(project::source_root);
        let objects = self.asset_property_object_ids();
        self.spawn_job("Writing scene source files…", ctx, move || {
            let workspace = crate::host::asset_workspace_at(&root, protected, &backend, objects)?
                .with_project_source(accepted?);
            Ok(Outcome::Asset(Box::new(
                workspace.edit_scene_source(&before, &edit)?,
            )))
        });
    }
    fn perform_asset_action(&mut self, action: BrowserAction, ctx: &egui::Context) {
        self.perform_asset_action_with_picker(action, ctx, native_dialogs::import_asset);
    }

    fn perform_asset_action_with_picker(
        &mut self,
        action: BrowserAction,
        ctx: &egui::Context,
        pick_import: impl FnOnce(&Path) -> Result<Option<PathBuf>, String> + Send + 'static,
    ) {
        if self.game_workbench.is_play_session() || self.playing {
            self.report_error("Stop Play before changing project files".into());
            return;
        }
        let material_apply = match &action {
            BrowserAction::SaveMaterial { id, bytes, .. } => {
                Some((id.clone(), module_engine_project::hash_bytes(bytes)))
            }
            _ => None,
        };
        let root = self.project_asset_root();
        let protected = self.asset_protected_paths();
        let backend_root = self
            .distribution
            .as_ref()
            .map(|distribution| distribution.package_root.clone())
            .unwrap_or_else(project::source_root);
        let property_object_ids = self.asset_property_object_ids();
        let preparation = crate::host::asset_workspace_at(
            &root,
            protected.clone(),
            &backend_root,
            property_object_ids.clone(),
        )
        .and_then(|workspace| {
            let mut candidate = self.document.clone();
            workspace.synchronize(&mut candidate)?;
            self.validate_candidate(&candidate, self.can_author_engine())?;
            if candidate != self.document {
                self.accept_asset_index(candidate);
            }
            let saved = if matches!(&action, BrowserAction::SaveMaterial { .. }) {
                self.save_material_context()
            } else {
                self.save_workflow()
            };
            if !saved {
                return Err(self.status.clone());
            }
            Ok(())
        });
        if let Err(error) = preparation {
            self.finish_material_attempt(material_apply.as_ref(), false);
            self.report_error(error);
            return;
        }
        self.flush_history();
        let before = self.document.clone();
        let project_path = PathBuf::from(&self.path);
        let accepted = self.source_files.clone();
        self.spawn_job("Changing assets…", ctx, move || {
            let accepted = accepted?;
            let workspace = crate::host::asset_workspace_at(
                &root,
                protected.clone(),
                &backend_root,
                property_object_ids,
            )?
            .with_project_source(accepted.clone());
            let manifest = AssetManifest::from_value(&before.asset_manifest)?;
            let mut operation = match action {
                BrowserAction::NewFolder { path } => workspace.create_folder(&before, &path)?,
                BrowserAction::NewMaterial { path } => workspace.create_material(&before, &path)?,
                BrowserAction::SaveMaterial {
                    id,
                    expected_hash,
                    bytes,
                } => {
                    let mut library = module_engine_content::ContentLibrary::new(&root)?;
                    #[cfg(feature = "texture-bake")]
                    library.bake_material_asset(&bytes)?;
                    #[cfg(not(feature = "texture-bake"))]
                    library.preview_material(&bytes)?;
                    workspace.edit_material(&before, &id, &expected_hash, bytes)?
                }
                BrowserAction::Rename { id, name } => {
                    if name.is_empty()
                        || name.contains(['/', '\\', ':'])
                        || matches!(name.as_str(), "." | "..")
                    {
                        return Err("Enter a file name without a path".into());
                    }
                    let entry = manifest.assets.get(&id).ok_or("Unknown asset ID")?;
                    let parent = entry.path.rsplit_once('/').ok_or("Asset parent missing")?.0;
                    workspace.move_asset(&before, &id, &format!("{parent}/{name}"))?
                }
                BrowserAction::Move { id, folder } => {
                    let entry = manifest.assets.get(&id).ok_or("Unknown asset ID")?;
                    let name = entry.path.rsplit('/').next().ok_or("Asset name missing")?;
                    workspace.move_asset(&before, &id, &format!("{folder}/{name}"))?
                }
                BrowserAction::Delete {
                    id,
                    replacement,
                    detach,
                } => {
                    let policy = replacement
                        .map(DeletePolicy::ReplaceWith)
                        .unwrap_or(if detach {
                            DeletePolicy::Detach
                        } else {
                            DeletePolicy::RefuseUsed
                        });
                    workspace.delete_asset(&before, &id, policy)?
                }
                BrowserAction::Restore { trash_id } => {
                    if workspace.scene_trash_identity(&trash_id)?.is_some() {
                        workspace.restore_scene_source(&before, &trash_id)?
                    } else {
                        workspace.restore_deleted(&before, &trash_id)?
                    }
                }
                BrowserAction::Import { folder } => {
                    if protected
                        .iter()
                        .any(|path| folder == *path || folder.starts_with(&format!("{path}/")))
                    {
                        return Err("Installed Engine resources are protected".into());
                    }
                    let Some(source) = pick_import(&root)? else {
                        return Ok(Outcome::Report("Import canceled".into()));
                    };
                    accepted.require_project_path(&project_path)?;
                    workspace.import_project_asset(&before, |stage| {
                        import_resource_at(stage, &root, &source, &folder, Ok)
                    })?
                }
                _ => return Err("Unsupported asset transaction".into()),
            };
            let validation = operation
                .document
                .game
                .as_ref()
                .map_or(Ok(()), |game| game.validate_scene_data());
            let publication = validation.and_then(|_| {
                if operation.source_files.is_none() {
                    operation.source_files = Some(project::save_with_source_state(
                        &project_path,
                        &operation.document,
                        &accepted,
                    )?);
                }
                Ok(())
            });
            if let Err(error) = publication {
                let rollback = operation.record.undo(&root, &operation.document);
                return Err(match rollback {
                    Ok(_) => format!("Save failed; files restored: {error}"),
                    Err(rollback) => format!(
                        "Save: {error}; file restoration: {rollback}. Log: .asset-history/{}",
                        operation.record.id
                    ),
                });
            }
            Ok(Outcome::Asset(Box::new(operation)))
        });
        if let Some(job) = &mut self.workflow.job {
            job.material_apply = material_apply;
        }
    }
    /// The first snapshot is a boundary, not a reachable file transition.
    /// Only IDs are inspected; pruning never traverses retained documents.
    pub(super) fn prune_asset_history(&mut self) {
        let retained: std::collections::BTreeSet<_> = self
            .history
            .entries()
            .iter()
            .skip(1)
            .map(|entry| entry.id)
            .collect();
        self.workflow
            .asset_history
            .retain(|id, _| retained.contains(id));
    }

    /// Returns true when a filesystem boundary was handled (including rejection).
    pub(super) fn asset_history_replay(&mut self, forward: bool) -> bool {
        if !forward && !self.history.can_undo() {
            return false;
        }
        let id = if forward {
            self.history.redo_id()
        } else {
            Some(self.history.current_id())
        };
        let Some(record) = id
            .and_then(|id| self.workflow.asset_history.get(&id))
            .cloned()
        else {
            return false;
        };
        if self.game_workbench.is_play_session() || self.playing {
            self.status = "Stop Play before undoing file changes".into();
            return true;
        }
        let root = self.project_asset_root();
        let result = (|| {
            let target = if forward {
                &record.after
            } else {
                &record.before
            };
            self.validate_candidate(target, self.can_author_engine())?;
            let accepted = self.source_files.as_ref().map_err(Clone::clone)?.clone();
            accepted.require_project_path(Path::new(&self.path))?;
            let (document, state, rollback_record) = if record.source_project.is_some() {
                let backend = self
                    .distribution
                    .as_ref()
                    .map(|d| d.package_root.clone())
                    .unwrap_or_else(project::source_root);
                let workspace = crate::host::asset_workspace_at(
                    &root,
                    self.asset_protected_paths(),
                    &backend,
                    self.asset_property_object_ids(),
                )?
                .with_project_source(accepted);
                let operation =
                    workspace.replay_project_operation(&record, &self.document, forward)?;
                (
                    operation.document,
                    operation
                        .source_files
                        .ok_or("Missing replay source generation")?,
                    Some(operation.record),
                )
            } else {
                let document = if forward {
                    record.redo(&root, &self.document)?
                } else {
                    record.undo(&root, &self.document)?
                };
                if let Err(error) = self.validate_asset_restore(&document) {
                    let rollback = if forward {
                        record.undo(&root, &document)
                    } else {
                        record.redo(&root, &document)
                    };
                    return Err(format!(
                        "{error}; rollback: {}",
                        rollback.err().unwrap_or_else(|| "files restored".into())
                    ));
                }
                match project::save_with_source_state(Path::new(&self.path), &document, &accepted) {
                    Ok(state) => (document, state, None),
                    Err(error) => {
                        let rollback = if forward {
                            record.undo(&root, &document)
                        } else {
                            record.redo(&root, &document)
                        };
                        return Err(format!(
                            "{error}; rollback: {}",
                            rollback.err().unwrap_or_else(|| "files restored".into())
                        ));
                    }
                }
            };
            if rollback_record.is_some()
                && let Err(error) = self.validate_asset_restore(&document)
            {
                let rollback = if let Some(record) = rollback_record {
                    record.undo(&root, &document)
                } else if forward {
                    record.undo(&root, &document)
                } else {
                    record.redo(&root, &document)
                };
                return Err(format!(
                    "{error}; rollback: {}",
                    rollback.err().unwrap_or_else(|| "files restored".into())
                ));
            }
            self.source_files = Ok(state);
            if forward {
                self.history.redo();
            } else {
                self.history.undo();
            }
            self.apply_restored_document(document);
            self.workflow.saved = self.document.clone();
            self.history_dirty = false;
            self.dirty = false;
            self.assets.invalidate();
            self.game_workbench.invalidate_assets();
            Ok(())
        })();
        self.status = match result {
            Ok(()) => format!(
                "{}: {}",
                if forward { "Redone" } else { "Undone" },
                record.label
            ),
            Err(error) => format!("File Undo/Redo did not complete: {error}"),
        };
        true
    }
    fn report_error(&mut self, error: String) {
        self.status = "Operation failed; the current project remains open".into();
        self.workflow.report = error;
        self.workflow.show_report = true;
    }
    #[cfg(feature = "verification")]
    pub(super) fn v050_completed(&self) -> bool {
        self.workflow
            .v050
            .as_ref()
            .is_some_and(|capture| capture.done)
    }

    /// V051 witnesses are written by the panes. Run their capture after the
    /// complete root layout, never before it or during a discarded sizing pass.
    #[cfg(feature = "verification")]
    pub(super) fn v051_capture_after_draw(&mut self, ui: &egui::Ui) {
        if std::env::var_os("MODULE_ENGINE_V051_USAGE").is_some()
            && !ui.is_sizing_pass()
            && !ui.ctx().will_discard()
            && ui.ctx().viewport_id() == egui::ViewportId::ROOT
        {
            self.workflow_capture_frame(ui.ctx());
        }
    }

    #[cfg(feature = "verification")]
    fn workflow_capture_frame(&mut self, ctx: &egui::Context) {
        let capture_ready = (std::env::var_os("MODULE_ENGINE_CAPTURE_WAIT_READY").is_none()
            || !self.game_workbench.has_pending_preparation())
            && (!self.ui_capture.requires_game_timings()
                || self.game_workbench.has_displayed_play_timings())
            && self.material_capture_ready(ctx)
            && self.material_matrix_done()
            && self
                .workflow
                .v050
                .as_ref()
                .is_none_or(|capture| capture.done)
            && self.composition_capture.done()
            && self.merge_capture.done();
        match self.ui_capture.tick(ctx, capture_ready) {
            Ok(true) => {
                self.workflow.allow_close = true;
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
            Err(error) => {
                eprintln!("{error}");
                self.workflow.allow_close = true;
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
            Ok(false) => {}
        }
    }

    pub(super) fn workflow_frame(&mut self, ctx: &egui::Context) {
        #[cfg(feature = "verification")]
        {
            self.material_matrix_tick(ctx);
            self.v050_tick(ctx);
            if std::env::var_os("MODULE_ENGINE_V051_USAGE").is_none() {
                self.workflow_capture_frame(ctx);
            }
        }
        let outcome = self
            .workflow
            .job
            .as_ref()
            .map(|job| job.receiver.try_recv());
        if let Some(result) = outcome {
            match result {
                Ok(result) => {
                    let material_apply = self
                        .workflow
                        .job
                        .as_ref()
                        .and_then(|job| job.material_apply.clone());
                    self.workflow.job = None;
                    let mut material_accepted = false;
                    match result {
                        Ok(Outcome::Dialog(purpose, path)) => {
                            self.complete_dialog(purpose, path, ctx)
                        }
                        Ok(Outcome::Saved(saved)) => {
                            let saved = *saved;
                            let name = saved.document.name;
                            if !self.load_workflow(saved.path) {
                                self.report_error(self.status.clone());
                            } else {
                                self.status = format!("Project ready: {name}");
                            }
                        }
                        Ok(Outcome::Asset(operation)) => {
                            let operation = *operation;
                            if let Err(error) = self.validate_document_restore(&operation.document)
                            {
                                let root = self.project_asset_root();
                                let rollback = operation
                                    .record
                                    .undo(&root, &operation.document)
                                    .and_then(|before| {
                                        if operation.record.source_project.is_some() {
                                            return Ok(());
                                        }
                                        let accepted = operation
                                            .source_files
                                            .as_ref()
                                            .ok_or("Missing committed source generation")?;
                                        self.source_files = Ok(project::save_with_source_state(
                                            Path::new(&self.path),
                                            &before,
                                            accepted,
                                        )?);
                                        Ok(())
                                    });
                                self.report_error(format!(
                                    "{error}; restoration: {}",
                                    rollback
                                        .err()
                                        .unwrap_or_else(|| "files and references restored".into())
                                ));
                                self.finish_material_attempt(material_apply.as_ref(), false);
                                return;
                            }
                            if operation.document == self.document
                                && operation.record.files.is_empty()
                                && operation.record.created_directories.is_empty()
                            {
                                if let Some(state) = operation.source_files {
                                    self.source_files = Ok(state);
                                }
                                self.status = "No authored source changes".into();
                                self.finish_material_attempt(material_apply.as_ref(), true);
                                return;
                            }
                            let newly_added_scene =
                                operation.document.game.as_ref().and_then(|g| {
                                    g.scenes
                                        .keys()
                                        .find(|id| {
                                            !operation.record.before.game.as_ref().is_some_and(
                                                |before| before.scenes.contains_key(*id),
                                            )
                                        })
                                        .cloned()
                                });
                            self.cancel_active_scene_gestures();
                            let label = operation.record.label.clone();
                            if let Some(state) = &operation.source_files {
                                self.source_files = Ok(state.clone());
                            }
                            self.apply_restored_document(operation.document.clone());
                            material_accepted = true;
                            self.history_dirty = false;
                            let entry =
                                self.history.record_transaction(&label, &operation.document);
                            self.workflow.asset_history.insert(entry, operation.record);
                            self.prune_asset_history();
                            self.workflow.saved = self.document.clone();
                            self.dirty = false;
                            self.assets.invalidate();
                            self.game_workbench.invalidate_assets();
                            if let Some(scene) = newly_added_scene {
                                self.open_authored_scene(&scene);
                            }
                            if operation.diagnostics.is_empty() {
                                self.status = label;
                            } else {
                                self.status = format!(
                                    "{label}; {} warnings — see report",
                                    operation.diagnostics.len()
                                );
                                self.workflow.report =
                                    format!("{label}\n\n{}", operation.diagnostics.join("\n\n"));
                                self.workflow.show_report = true;
                            }
                        }
                        Ok(Outcome::Report(report)) => {
                            self.status = "Operation complete".into();
                            self.workflow.report = report;
                            self.workflow.show_report = true;
                        }
                        Err(error) => self.report_error(error),
                    }
                    self.finish_material_attempt(material_apply.as_ref(), material_accepted);
                }
                Err(mpsc::TryRecvError::Disconnected) => {
                    let material_apply = self
                        .workflow
                        .job
                        .as_ref()
                        .and_then(|job| job.material_apply.clone());
                    self.workflow.job = None;
                    self.finish_material_attempt(material_apply.as_ref(), false);
                    self.report_error("The worker thread exited without a result".into());
                }
                Err(mpsc::TryRecvError::Empty) => {}
            }
        }
        if ctx.input(|i| i.viewport().close_requested()) && self.scene_source_ui.active() {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            self.status = "Finish or cancel the scene dialog before closing".into();
        }
        if ctx.input(|i| i.viewport().close_requested())
            && !self.workflow.allow_close
            && !self.scene_source_ui.active()
        {
            if self.workflow.job.is_some() || self.workflow.guard.is_some() {
                ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            } else if self.has_unsaved_work() {
                ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
                self.workflow.guard = Some(Action::Quit);
            }
        }
        self.workflow_shortcuts(ctx);
    }
    pub(super) fn workflow_shortcuts(&mut self, ctx: &egui::Context) {
        // The held move owns keyboard cancellation and pointer input until
        // release. Do not open another document/workspace mid-transaction.
        if self.area_drag.is_some() {
            return;
        }
        if !ctx.input(|i| i.focused) {
            return;
        }
        if !self.workflow.blocks_document_edits() {
            let text = ctx.text_edit_focused();
            let command = ctx.input_mut(|i| {
                if i.consume_key(Modifiers::COMMAND | Modifiers::SHIFT, Key::S) {
                    Some(Command::SaveAs)
                } else if i.consume_key(Modifiers::COMMAND, Key::S) {
                    Some(Command::Save)
                } else if i.consume_key(Modifiers::COMMAND, Key::O) {
                    Some(Command::Open)
                } else if i.consume_key(Modifiers::COMMAND, Key::N) {
                    Some(Command::NewEmpty)
                } else if !text
                    && (i.consume_key(Modifiers::COMMAND | Modifiers::SHIFT, Key::Z)
                        || i.consume_key(Modifiers::COMMAND, Key::Y))
                {
                    Some(Command::Redo)
                } else if !text && i.consume_key(Modifiers::COMMAND, Key::Z) {
                    Some(Command::Undo)
                } else {
                    None
                }
            });
            if let Some(command) = command {
                self.dispatch_command(command, ctx);
            }
        }
    }
    pub(super) fn command_available(&self, command: Command) -> bool {
        if self.workflow.blocks_document_edits() {
            return false;
        }
        match command {
            Command::ExportSource | Command::ExportTeam | Command::UpdateEngineContracts => {
                self.can_author_engine()
            }
            Command::NewEmpty => self.document.game.is_some() || self.can_author_engine(),
            Command::ExportPlayer => self.document.game.is_some(),
            Command::Undo => self.history_dirty || self.history.can_undo(),
            Command::Redo => self.history.can_redo(),
            Command::Stop => self.playing || self.game_workbench.is_play_session(),
            Command::Restart => {
                self.game_workbench.is_play_session() && self.game_workbench.has_game_host()
            }
            _ => true,
        }
    }
    #[cfg(test)]
    pub(super) fn workflow_report_text(&self) -> &str {
        &self.workflow.report
    }
    fn command_disabled_reason(&self, command: Command) -> &'static str {
        if self.workflow.blocks_document_edits() {
            return "Finish the current dialog or operation first.";
        }
        match command {
            Command::Stop => "No active Play session.",
            Command::Restart => "Start Play and wait for the Game host to be ready.",
            Command::ExportSource | Command::ExportTeam | Command::UpdateEngineContracts => {
                "Requires Full with checked engine sources."
            }
            Command::ExportPlayer => "Open a game project first.",
            Command::Undo => "No earlier authored change.",
            Command::Redo => "No later authored change.",
            _ => "Unavailable for the current project or distribution.",
        }
    }
    pub(super) fn dispatch_command(&mut self, command: Command, ctx: &egui::Context) {
        if self.scene_source_ui.active() {
            self.status = "Finish or cancel the scene dialog first".into();
            return;
        }

        if !self.command_available(command) {
            return;
        }
        self.cancel_active_scene_gestures();
        match command {
            Command::NewEmpty => {
                self.request_action(Action::New(workspace_files::ProjectTemplate::Empty), ctx)
            }
            Command::UpdateEngineContracts => {
                let backend = self
                    .distribution
                    .as_ref()
                    .map(|d| d.package_root.clone())
                    .unwrap_or_else(crate::project::source_root);
                match crate::engine_profiles::update_contracts(&self.document, &backend) {
                    Ok(candidate) => {
                        self.history
                            .record("Publish Engine profile and exact contracts", &candidate);
                        self.prune_asset_history();
                        self.document = candidate;
                        self.authoring_intent = true;
                        self.changed(true);
                        self.status="Engine profile published locally; exact active contracts updated. Save to persist.".into();
                    }
                    Err(error) => self.status = error,
                }
            }
            Command::Open => self.request_action(Action::Open, ctx),
            Command::Save => {
                if !self.save_workflow() {
                    self.workflow.report = self.status.clone();
                    self.workflow.show_report = true;
                }
            }
            Command::SaveAs => match self.file_operation_candidate() {
                Ok(_) => self.start_dialog(DialogPurpose::SaveAs, ctx),
                Err(e) => self.report_error(e),
            },
            Command::Import => self.request_asset_action(
                BrowserAction::Import {
                    folder: "assets/imported".into(),
                },
                ctx,
            ),
            Command::ExportPlayer => self.request_action(Action::Export(ExportKind::Player), ctx),
            Command::ExportTeam => self.request_action(Action::Export(ExportKind::Team), ctx),
            Command::ExportSource => self.request_action(Action::Export(ExportKind::Source), ctx),
            Command::Check => self.request_action(Action::Check, ctx),
            Command::Quit => self.request_action(Action::Quit, ctx),
            Command::Undo => self.undo(),
            Command::Redo => self.redo(),
            Command::History => self.open_window(EditorType::History),
            Command::Diagnostics => self.open_window(EditorType::Diagnostics),
            Command::ProjectSettings => self.open_window(EditorType::ProjectSettings),
            Command::SaveLayout => self.save_personal_layouts(),
            Command::LoadLayout => self.load_personal_layouts(),
            Command::ResetLayout => {
                self.workflow.workspace_dialog = Some(super::workspaces::WorkspaceDialog::Reset(
                    self.workspaces.active_id(),
                    self.workspace,
                ));
            }
            Command::PlayPause => {
                if !self.playing
                    && let Err(error) = self.require_resolved_module_tools("Play")
                {
                    self.report_error(error);
                    return;
                }
                self.playing = !self.playing;
            }
            Command::Restart => {
                if let Err(error) = self.game_workbench.restart_game() {
                    self.status = error;
                }
            }
            Command::Stop => self.stop_game(),
        }
    }
    fn menu_item(&self, ui: &mut egui::Ui, command: Command, label: &str, shortcut: &str) -> bool {
        let clicked = ui
            .add_enabled(
                self.command_available(command),
                egui::Button::new(label).shortcut_text(shortcut),
            )
            .on_disabled_hover_text(self.command_disabled_reason(command))
            .clicked();
        if clicked {
            ui.close();
        }
        clicked
    }
    pub(super) fn draw_workflow_toolbar(&mut self, ui: &mut egui::Ui) {
        // Shell density is local: inspectors and dialogs keep their form spacing.
        super::editor_ui::compact_spacing(ui);
        // One row when it fits; wrapping retains every existing command.
        ui.spacing_mut().item_spacing.y = 0.;
        self.workflow.menu_rects.clear();
        let compact_shell = ui.available_width() < editor_ui::COMPACT_HOST_WIDTH;
        let mut commands = vec![];
        let mut recent = None;
        let mut window = None;
        ui.horizontal_wrapped(|ui| {
            ui.set_min_height(editor_ui::TOP_ROW_HEIGHT);
            ui.set_row_height(editor_ui::TOP_ROW_HEIGHT);
            ui.spacing_mut().item_spacing =
                Vec2::new(editor_ui::TOP_ROW_GAP, editor_ui::TOP_ROW_GAP);
            let menu_width = super::ui_kit::shell_menu_group_width(ui);
            ui.allocate_ui_with_layout(
                Vec2::new(menu_width, editor_ui::TOP_ROW_HEIGHT),
                egui::Layout::left_to_right(egui::Align::Center),
                |ui| {
                    egui::MenuBar::new()
                        .style(super::ui_kit::shell_menu_style)
                        .ui(ui, |ui| {
                            {
                                let mut draw_menus = |ui: &mut egui::Ui| {
                                    let menu = ui.menu_button("File", |ui| {
                                        if self.menu_item(
                                            ui,
                                            Command::NewEmpty,
                                            "New Project…",
                                            "Ctrl+N",
                                        ) {
                                            commands.push(Command::NewEmpty);
                                        }
                                        if self.menu_item(
                                            ui,
                                            Command::Open,
                                            "Open Project…",
                                            "Ctrl+O",
                                        ) {
                                            commands.push(Command::Open);
                                        }
                                        ui.menu_button("Recent Projects", |ui| {
                                            if self.workflow.recent.paths.is_empty() {
                                                ui.label("No recent projects");
                                            }
                                            for path in &self.workflow.recent.paths {
                                                let label = format!(
                                                    "{} / {}",
                                                    path.parent()
                                                        .and_then(Path::file_name)
                                                        .unwrap_or_default()
                                                        .to_string_lossy(),
                                                    path.file_name()
                                                        .unwrap_or_default()
                                                        .to_string_lossy()
                                                );
                                                if ui
                                                    .add_enabled(
                                                        !self.workflow.blocks_document_edits(),
                                                        egui::Button::new(label),
                                                    )
                                                    .on_hover_text(path.display().to_string())
                                                    .clicked()
                                                {
                                                    recent = Some(path.clone());
                                                    ui.close();
                                                }
                                            }
                                        });
                                        if self.can_review_custom_permission()
                                            && ui
                                                .add_enabled(
                                                    !self.workflow.blocks_document_edits(),
                                                    egui::Button::new(
                                                        "Review Custom Rust permission…",
                                                    ),
                                                )
                                                .clicked()
                                        {
                                            self.workflow.review_custom_permission = true;
                                            ui.close();
                                        }
                                        ui.separator();
                                        for (command, label, shortcut) in [
                                            (Command::Save, "Save Project", "Ctrl+S"),
                                            (Command::SaveAs, "Save As…", "Ctrl+Shift+S"),
                                            (Command::Import, "Import Asset…", ""),
                                        ] {
                                            if self.menu_item(ui, command, label, shortcut) {
                                                commands.push(command);
                                            }
                                        }
                                        self.scene_file_menu(ui);
                                        ui.menu_button("Export", |ui| {
                                            for (command, label) in [
                                                (Command::ExportPlayer, "Windows Player…"),
                                                (Command::ExportTeam, "Team editor…"),
                                                (Command::ExportSource, "Full source project…"),
                                            ] {
                                                if self.menu_item(ui, command, label, "") {
                                                    commands.push(command);
                                                }
                                            }
                                        });
                                        ui.separator();
                                        if self.menu_item(ui, Command::Quit, "Exit", "") {
                                            commands.push(Command::Quit);
                                        }
                                    });
                                    self.workflow
                                        .menu_rects
                                        .insert("File".into(), menu.response.rect);
                                    let menu = ui.menu_button("Edit", |ui| {
                                        for (command, label, shortcut) in [
                                            (Command::Undo, "Undo", "Ctrl+Z"),
                                            (Command::Redo, "Redo", "Ctrl+Y / Ctrl+Shift+Z"),
                                            (Command::History, "History / Merge", ""),
                                            (Command::ProjectSettings, "Project Settings", ""),
                                        ] {
                                            if self.menu_item(ui, command, label, shortcut) {
                                                commands.push(command);
                                            }
                                        }
                                    });
                                    self.workflow
                                        .menu_rects
                                        .insert("Edit".into(), menu.response.rect);
                                    let menu = ui.menu_button("Tools", |ui| {
                                        for (command, label) in [
                                            (
                                                Command::PlayPause,
                                                if self.playing {
                                                    "Pause Game"
                                                } else {
                                                    "Play Game"
                                                },
                                            ),
                                            (Command::Stop, "Stop Game"),
                                            (Command::Restart, "Restart Game"),
                                        ] {
                                            if self.menu_item(ui, command, label, "") {
                                                commands.push(command);
                                            }
                                        }
                                        ui.separator();
                                        for (command, label) in [
                                            (Command::Check, "Check Project"),
                                            (
                                                Command::UpdateEngineContracts,
                                                "Publish Engine profile / update contracts",
                                            ),
                                            (Command::ExportPlayer, "Build Windows Player…"),
                                            (Command::Diagnostics, "Diagnostics"),
                                        ] {
                                            if self.menu_item(ui, command, label, "") {
                                                commands.push(command);
                                            }
                                        }
                                        if ui
                                            .add_enabled(
                                                !self.workflow.report.is_empty(),
                                                egui::Button::new("Last operation report"),
                                            )
                                            .clicked()
                                        {
                                            self.workflow.show_report = true;
                                            ui.close();
                                        }
                                    });
                                    self.workflow
                                        .menu_rects
                                        .insert("Tools".into(), menu.response.rect);
                                    let menu = ui.menu_button("Windows", |ui| {
                                        let available = self.available_editors();
                                        for group in [
                                            "Composition",
                                            "Authoring",
                                            "Code",
                                            "Play",
                                            "Review",
                                            "Game tools",
                                            "Module tools",
                                            "Legacy",
                                        ] {
                                            let entries: Vec<_> = available
                                                .iter()
                                                .filter(|d| {
                                                    self.window_menu_group(&d.editor) == group
                                                })
                                                .collect();
                                            if entries.is_empty() {
                                                continue;
                                            }
                                            ui.menu_button(
                                                match group {
                                                    "Composition" => "Engine",
                                                    "Legacy" => "Additional views",
                                                    _ => group,
                                                },
                                                |ui| {
                                                    for descriptor in entries {
                                                        if ui
                                                            .add_enabled(
                                                                !self
                                                                    .workflow
                                                                    .blocks_document_edits(),
                                                                egui::Button::new(
                                                                    &descriptor.label,
                                                                ),
                                                            )
                                                            .clicked()
                                                        {
                                                            window =
                                                                Some(descriptor.editor.clone());
                                                            ui.close();
                                                        }
                                                    }
                                                },
                                            );
                                        }
                                        ui.separator();
                                        ui.menu_button("Workspaces", |ui| {
                                            if ui.button("Create workspace…").clicked() {
                                                self.workflow.workspace_dialog = Some(
                                                    super::workspaces::WorkspaceDialog::Create(
                                                        String::new(),
                                                    ),
                                                );
                                                ui.close();
                                            }
                                            if let Some(id) = self.workspaces.active_id() {
                                                if ui.button("Rename current workspace…").clicked()
                                                {
                                                    self.workflow.workspace_dialog = Some(
                                                        super::workspaces::WorkspaceDialog::Rename(
                                                            id,
                                                            self.workspaces
                                                                .active_name()
                                                                .unwrap_or_default(),
                                                        ),
                                                    );
                                                    ui.close();
                                                }
                                                if ui.button("Delete current workspace…").clicked()
                                                {
                                                    self.workflow.workspace_dialog = Some(
                                                        super::workspaces::WorkspaceDialog::Delete(
                                                            id,
                                                        ),
                                                    );
                                                    ui.close();
                                                }
                                            }
                                            for (command, label) in [
                                                (Command::SaveLayout, "Save layouts"),
                                                (Command::LoadLayout, "Reload saved layouts"),
                                                (Command::ResetLayout, "Reset selected layout…"),
                                            ] {
                                                if self.menu_item(ui, command, label, "") {
                                                    commands.push(command);
                                                }
                                            }
                                        });
                                    });
                                    self.workflow
                                        .menu_rects
                                        .insert("Windows".into(), menu.response.rect);
                                };
                                if compact_shell {
                                    let menu = ui.menu_button("Menu", &mut draw_menus);
                                    self.workflow
                                        .menu_rects
                                        .insert("Menu".into(), menu.response.rect);
                                } else {
                                    draw_menus(ui);
                                }
                            }
                            ui.separator();
                            ui.add_enabled_ui(!self.workflow.blocks_document_edits(), |ui| {
                                let width = ui
                                    .available_width()
                                    .min(editor_ui::WORKSPACE_GROUP_MAX_WIDTH);
                                ui.allocate_ui_with_layout(
                                    // Keep tabs inside MenuBar's centered button row. Filling
                                    // the outer shell height here would move the next group down.
                                    Vec2::new(width, editor_ui::WORKSPACE_TAB_HEIGHT),
                                    egui::Layout::left_to_right(egui::Align::Center),
                                    |ui| {
                                        ui.set_max_width(width);
                                        ui.spacing_mut().interact_size.y =
                                            editor_ui::WORKSPACE_TAB_HEIGHT;
                                        ui.style_mut().wrap_mode =
                                            Some(egui::TextWrapMode::Truncate);
                                        self.workspace_tabs(ui)
                                    },
                                );
                            });
                        });
                },
            );
            if compact_shell
                || ui.available_size_before_wrap().x
                    < super::ui_kit::project_group_min_width(ui, self.has_unsaved_work())
            {
                ui.end_row();
            }
            // Start with the full row height. A nested horizontal_wrapped would
            // center a button-height child here and grow it downwards afterwards.
            ui.allocate_ui_with_layout(
                Vec2::new(
                    ui.available_size_before_wrap().x.max(0.),
                    editor_ui::TOP_ROW_HEIGHT,
                ),
                egui::Layout::left_to_right(egui::Align::Center).with_main_wrap(true),
                |ui| {
                    ui.set_min_height(editor_ui::TOP_ROW_HEIGHT);
                    ui.spacing_mut().item_spacing.x = editor_ui::TOP_ROW_GAP;
                    use super::editor_ui::{self, Icon};
                    let title = self.document.name.clone();
                    let dirty = self.has_unsaved_work();
                    let identity_width = super::ui_kit::project_title_width(ui, dirty);
                    ui.allocate_ui_with_layout(
                        Vec2::new(identity_width, editor_ui::TOP_ROW_HEIGHT),
                        egui::Layout::left_to_right(egui::Align::Center),
                        |ui| {
                            ui.set_width(identity_width);
                            ui.add(
                                egui::Label::new(egui::RichText::new(title).strong()).truncate(),
                            )
                            .on_hover_text(&self.path)
                            .context_menu(|ui| {
                                ui.label(&self.path);
                                if ui.button("Copy project path").clicked() {
                                    ui.ctx().copy_text(self.path.clone());
                                    ui.close();
                                }
                            });
                        },
                    );
                    if dirty {
                        super::ui_kit::badge_with_tone(
                            ui,
                            "Unsaved",
                            super::ui_kit::BadgeTone::Warning,
                        );
                    }
                    ui.separator();
                    for (command, icon, label) in [
                        (
                            Command::PlayPause,
                            if self.playing {
                                Icon::Pause
                            } else {
                                Icon::Play
                            },
                            if self.playing {
                                "Pause · retain the Play copy"
                            } else {
                                "Play · run a copy of the authored scene"
                            },
                        ),
                        (Command::Stop, Icon::Stop, "Stop · return to authored Scene"),
                        (
                            Command::Restart,
                            Icon::Restart,
                            "Restart Game · restart the current Play session",
                        ),
                    ] {
                        let enabled = self.command_available(command);
                        let help = if enabled {
                            label.to_owned()
                        } else {
                            format!(
                                "{label}\nUnavailable: {}",
                                self.command_disabled_reason(command)
                            )
                        };
                        let response = editor_ui::icon_button_sized(
                            ui,
                            icon,
                            &help,
                            enabled,
                            false,
                            editor_ui::BUTTON_HEIGHT,
                        );
                        self.workflow
                            .command_targets
                            .insert(format!("{command:?}"), response.rect);
                        if response.clicked() {
                            commands.push(command);
                        }
                    }
                    ui.separator();
                    let save = editor_ui::icon_button_sized(
                        ui,
                        Icon::Save,
                        "Save Project · Ctrl+S",
                        self.command_available(Command::Save),
                        false,
                        editor_ui::BUTTON_HEIGHT,
                    );
                    self.workflow
                        .command_targets
                        .insert("Save".into(), save.rect);
                    if save.clicked() {
                        commands.push(Command::Save);
                    }
                    let rights = if self.can_author_engine() {
                        "Full · sources checked"
                    } else {
                        "Project editing · Engine locked"
                    };
                    let rights_width = ui
                        .painter()
                        .layout_no_wrap(
                            rights.into(),
                            egui::TextStyle::Body.resolve(ui.style()),
                            editor_ui::TEXT,
                        )
                        .size()
                        .x
                        + 2. * f32::from(editor_ui::BADGE_PADDING_X);
                    if ui.available_size_before_wrap().x >= rights_width {
                        super::ui_kit::badge(ui, rights);
                    }
                    if let Some(job) = &self.workflow.job {
                        ui.spinner();
                        let progress = format!(
                            "{} · {:.1}s",
                            job.title,
                            job.started.elapsed().as_secs_f32()
                        );
                        ui.add(egui::Label::new(&progress).truncate())
                            .on_hover_text(progress);
                    }
                },
            );
        });
        let ctx = ui.ctx().clone();
        if let Some(path) = recent {
            self.request_action(Action::OpenPath(path), &ctx);
        }
        if let Some(kind) = window {
            self.open_window(kind);
        }
        for command in commands {
            self.dispatch_command(command, &ctx);
        }
    }
    /// Explicit screenshot diagnostics click a real menu after its first layout.
    /// Ordinary input is untouched; only the calling application's egui stream
    /// receives these events, never other desktop windows.
    #[cfg(feature = "verification")]
    pub(super) fn workflow_capture_input(&mut self, input: &mut egui::RawInput) {
        if self
            .workflow
            .material_matrix
            .as_ref()
            .is_some_and(|matrix| matrix.stage < 3)
        {
            return;
        }
        if self.workflow.capture_material.is_some() {
            input.focused = true;
        }
        if let Some(MaterialCapture::Drag { start, value, step }) = self.workflow.capture_material {
            // Keep the button down across frames so the real DragValue owns the pointer.
            let pos = start + egui::vec2([0., 12., 80., 80.][usize::from(step)], 0.);
            input.events.push(egui::Event::PointerMoved(pos));
            if step == 0 || step == 3 {
                input.events.push(egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed: step == 0,
                    modifiers: Modifiers::NONE,
                });
            }
            self.workflow.capture_material = Some(if step == 3 {
                MaterialCapture::Edited(value)
            } else {
                MaterialCapture::Drag {
                    start,
                    value,
                    step: step + 1,
                }
            });
            return;
        }
        if let Some(MaterialCapture::Tile) = self.workflow.capture_material
            && !self.game_workbench.has_pending_preparation()
            && let Some(rect) = self.assets.capture_material_target()
        {
            // Let egui resolve hover against the painted tile before pressing it.
            let pos = rect.center();
            input.events.push(egui::Event::PointerMoved(pos));
            self.workflow.capture_material = Some(MaterialCapture::PressTile(pos));
            return;
        }
        if let Some(MaterialCapture::PressTile(pos) | MaterialCapture::ReleaseTile(pos)) =
            self.workflow.capture_material
        {
            let pressed = matches!(
                self.workflow.capture_material,
                Some(MaterialCapture::PressTile(_))
            );
            if pressed
                && (self.game_workbench.has_pending_preparation()
                    || !self
                        .assets
                        .capture_material_target()
                        .is_some_and(|rect| rect.center() == pos))
            {
                // Scene preparation can trigger a new asset scan after the tile first paints.
                self.workflow.capture_material = Some(MaterialCapture::Tile);
                return;
            }
            input.events.extend([
                egui::Event::PointerMoved(pos),
                egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: Modifiers::NONE,
                },
            ]);
            self.workflow.capture_material = Some(if pressed {
                MaterialCapture::ReleaseTile(pos)
            } else {
                eprintln!("Material Details diagnostic: clicked Helmet surface.material once");
                MaterialCapture::Opened
            });
            return;
        }
        if let Some(MaterialCapture::Apply(rect, roughness)) = self.workflow.capture_material {
            Self::add_capture_click(input, rect.center(), egui::PointerButton::Primary);
            self.workflow.capture_material = Some(MaterialCapture::Applied(roughness));
            return;
        }
        if let Some(MaterialCapture::OpenFileMenu) = self.workflow.capture_material
            && let Some(rect) = self.workflow.menu_rects.get("File")
        {
            Self::add_capture_click(input, rect.center(), egui::PointerButton::Primary);
            self.workflow.capture_material = Some(MaterialCapture::CheckFileMenu);
            return;
        }
        if matches!(
            self.workflow.capture_material,
            Some(MaterialCapture::OpenFileMenu)
        ) && let Some(rect) = self.workflow.menu_rects.get("Menu")
        {
            Self::add_capture_click(input, rect.center(), egui::PointerButton::Primary);
            return;
        }
        if let Some(MaterialCapture::CloseFileMenu) = self.workflow.capture_material {
            for pressed in [true, false] {
                input.events.push(egui::Event::Key {
                    key: egui::Key::Escape,
                    physical_key: None,
                    pressed,
                    repeat: false,
                    modifiers: Modifiers::NONE,
                });
            }
            self.workflow.capture_material = Some(MaterialCapture::Settled);
            return;
        }
        let Some(menu) = &self.workflow.capture_menu else {
            return;
        };
        let direct = self.workflow.menu_rects.get(menu);
        let Some(rect) = direct.or_else(|| self.workflow.menu_rects.get("Menu")) else {
            return;
        };
        Self::add_capture_click(input, rect.center(), egui::PointerButton::Primary);
        if direct.is_some() {
            self.workflow.capture_menu = None;
        }
    }

    #[cfg(feature = "verification")]
    fn add_capture_click(input: &mut egui::RawInput, pos: egui::Pos2, button: egui::PointerButton) {
        input.focused = true;
        input.events.extend([
            egui::Event::PointerMoved(pos),
            egui::Event::PointerButton {
                pos,
                button,
                pressed: true,
                modifiers: Modifiers::NONE,
            },
            egui::Event::PointerButton {
                pos,
                button,
                pressed: false,
                modifiers: Modifiers::NONE,
            },
        ]);
    }

    #[cfg(feature = "verification")]
    fn material_capture_ready(&mut self, ctx: &egui::Context) -> bool {
        match self.workflow.capture_material {
            None => true,
            Some(MaterialCapture::Settled) => {
                !egui::Popup::is_any_open(ctx)
                    && self
                        .assets
                        .capture_material_details()
                        .is_some_and(|details| details.preview_ready)
            }
            Some(MaterialCapture::Transitioned) => true,
            Some(MaterialCapture::Before) => self.assets.capture_material_target().is_some(),
            Some(MaterialCapture::Opened) => {
                if let Some(details) = self.assets.capture_material_details()
                    && details.preview_ready
                {
                    eprintln!(
                        "Material Details diagnostic: sphere ready and Roughness visible ({})",
                        details.value
                    );
                    if self.workflow.capture_roughness_edit {
                        self.workflow.capture_material = Some(MaterialCapture::Drag {
                            start: details.roughness.center(),
                            value: details.value,
                            step: 0,
                        });
                        return false;
                    }
                    self.workflow.capture_material = Some(MaterialCapture::OpenFileMenu);
                    return false;
                }
                false
            }
            Some(MaterialCapture::Edited(original)) => {
                let Some(details) = self.assets.capture_material_details() else {
                    return false;
                };
                if (details.value - original).abs() < 0.1 || !details.preview_ready {
                    return false;
                }
                eprintln!(
                    "Material Details diagnostic: dragged Roughness {original} -> {}, sphere ready",
                    details.value
                );
                if self.material_matrix_edited(ctx, details.value) {
                    return false;
                }
                if std::env::var("MODULE_ENGINE_CAPTURE_MATERIAL").as_deref() == Ok("transition") {
                    eprintln!(
                        "Material draft transition: before value={} unsaved={}",
                        details.value,
                        self.has_unsaved_work()
                    );
                    // The drag uses real egui pointer events. This invokes the same
                    // command handler as Recent/Open, inside the live native window.
                    self.request_action(Action::OpenPath(PathBuf::from(&self.path)), ctx);
                    eprintln!(
                        "Material draft transition: after guard={} details={} unsaved={}",
                        self.workflow.guard.is_some(),
                        self.assets.capture_material_details().is_some(),
                        self.has_unsaved_work()
                    );
                    self.workflow.capture_material = Some(MaterialCapture::Transitioned);
                    return false;
                }
                if self.workflow.capture_roughness_apply {
                    if let Some(rect) = details.apply {
                        self.workflow.capture_material =
                            Some(MaterialCapture::Apply(rect, details.value));
                    }
                    return false;
                }
                self.workflow.capture_material = Some(MaterialCapture::Settled);
                true
            }
            Some(MaterialCapture::Applied(roughness)) => {
                if !self.workflow.blocks_document_edits()
                    && self
                        .assets
                        .capture_material_details()
                        .is_some_and(|details| {
                            details.apply.is_none()
                                && details.preview_ready
                                && details.value == roughness
                        })
                {
                    eprintln!(
                        "Material Details diagnostic: Apply completed with Roughness {roughness}"
                    );
                    self.workflow.capture_material = Some(MaterialCapture::Settled);
                    return true;
                }
                false
            }
            Some(MaterialCapture::CheckFileMenu) => {
                if egui::Popup::is_any_open(ctx) {
                    eprintln!("Material Details diagnostic: File menu opened with Details visible");
                    self.workflow.capture_material = Some(MaterialCapture::CloseFileMenu);
                }
                false
            }
            Some(
                MaterialCapture::Tile
                | MaterialCapture::PressTile(_)
                | MaterialCapture::ReleaseTile(_)
                | MaterialCapture::Apply(..)
                | MaterialCapture::Drag { .. }
                | MaterialCapture::OpenFileMenu
                | MaterialCapture::CloseFileMenu,
            ) => false,
        }
    }
    pub(super) fn draw_workflow_modals(&mut self, ctx: &egui::Context) {
        use crate::team_custom_consent::Choice;
        if self.workflow.review_custom_permission {
            let prompt = egui::Modal::new(egui::Id::new("team-custom-rust-permission")).frame(super::ui_kit::dialog_frame()).show(ctx, |ui| {
                ui.set_width((ctx.content_rect().width() - 32.).clamp(160., 560.));
                ui.heading("Allow Custom Rust compilation?");
                egui::ScrollArea::vertical()
                    .max_height((ctx.content_rect().height() - 144.).clamp(40., 260.))
                    .show(ui, |ui| {
                        ui.label("Compiling Custom Rust can run build scripts and procedural macros with your account's permissions. The editor remembers this choice for the project below.");
                        ui.add(egui::Label::new(&self.path).wrap().selectable(true));
                    });
                ui.horizontal_wrapped(|ui| {
                    if ui.button("Open without compiling").clicked() {
                        Some(Choice::Deny)
                    } else if ui.button("Allow compilation").clicked() {
                        Some(Choice::Allow)
                    } else {
                        None
                    }
                }).inner
            });
            if let Some(choice) = prompt.inner {
                self.finish_custom_permission(choice);
            } else if prompt.should_close() {
                self.workflow.review_custom_permission = false;
            }
            return;
        }
        self.draw_workspace_dialog(ctx);
        if !self.workflow.blocks_document_edits() {
            self.draw_scene_source_dialog(ctx);
        }
        self.draw_new_project_dialog(ctx);
        self.draw_unsaved_project_dialog(ctx);
        self.draw_operation_report(ctx);
    }

    #[cfg(feature = "verification")]
    pub(super) fn show_unsaved_verification_guard(
        &mut self,
        ctx: &egui::Context,
    ) -> Result<(), String> {
        #[cfg(not(test))]
        if !self.ui_capture.is_configured() {
            return Err("Native Unsaved verification requires configured capture shutdown".into());
        }
        if self.workflow.blocks_document_edits()
            || self.scene_source_ui.active()
            || self.has_unsaved_work()
        {
            return Err("Unsaved verification requires an idle unchanged input".into());
        }
        // A local JSON-text draft exercises the real guard without publishing
        // a candidate or changing the authored document/history/files.
        self.json_draft =
            serde_json::to_string_pretty(&self.document).map_err(|error| error.to_string())?;
        self.json_draft.push('\n');
        self.json_dirty = true;
        self.request_action(Action::Quit, ctx);
        if !matches!(self.workflow.guard, Some(Action::Quit)) {
            return Err("Unsaved verification did not enter the Quit guard".into());
        }
        // workflow_capture_frame permits capture shutdown directly; no guard
        // choice, Save, native picker or publication is dispatched.
        Ok(())
    }

    #[cfg(feature = "verification")]
    pub(super) fn show_new_project_verification_form(&mut self) -> Result<(), String> {
        if self.workflow.blocks_document_edits() || self.scene_source_ui.active() {
            return Err("Finish the current operation before showing the verification form".into());
        }
        self.workflow.new_project_dialog = Some(new_project_dialog::NewProjectDialog::new(
            workspace_files::ProjectTemplate::Empty,
            self.workflow.new_engine_choice,
        ));
        Ok(())
    }

    fn draw_new_project_dialog(&mut self, ctx: &egui::Context) {
        let Some(mut dialog) = self.workflow.new_project_dialog.take() else {
            return;
        };
        let mut templates = vec![new_project_dialog::FirstScene::EMPTY];
        templates.extend(
            module_engine_editor_composition::authoring()
                .templates()
                .map(|template| new_project_dialog::FirstScene {
                    id: workspace_files::ProjectTemplate(template.id),
                    label: template.menu_label,
                    project_name: template.label,
                }),
        );
        match dialog.show(ctx, self.can_author_engine(), &templates) {
            Some(new_project_dialog::Outcome::Cancel) => {
                self.workflow.new_uses_saved = false;
                self.workflow.new_project_name = None;
            }
            Some(new_project_dialog::Outcome::Create {
                name,
                template,
                engine,
            }) => {
                self.workflow.new_engine_choice = engine;
                self.workflow.new_project_name = name;
                self.start_dialog(DialogPurpose::New(template), ctx);
            }
            None => self.workflow.new_project_dialog = Some(dialog),
        }
    }

    fn resolve_guard(&mut self, choice: u8, ctx: &egui::Context) {
        if self.workflow.guard.is_none() {
            return;
        }
        match choice {
            0 => {
                let saved = if self.applying_material() {
                    self.save_material_context()
                } else {
                    self.save_workflow()
                };
                if saved && let Some(action) = self.workflow.guard.take() {
                    self.perform_action(action, ctx);
                }
            }
            1 => {
                if let Err(error) = self.require_resolved_module_tools("continuing") {
                    self.status = error;
                    return;
                }
                if matches!(
                    self.workflow.guard,
                    Some(Action::Asset(_) | Action::Scene(_))
                ) {
                    return;
                }
                if let Some(action) = self.workflow.guard.take() {
                    self.workflow.new_uses_saved = matches!(action, Action::New(_));
                    self.perform_action(action, ctx);
                }
            }
            _ => self.cancel_guard(),
        }
    }
}
fn read_tail(path: &Path) -> String {
    match fs::read(path) {
        Ok(bytes) => {
            String::from_utf8_lossy(&bytes[bytes.len().saturating_sub(32_768)..]).into_owned()
        }
        Err(e) => e.to_string(),
    }
}
#[cfg(feature = "verification")]
pub(super) fn import_resource(root: &Path, source: &Path) -> Result<String, String> {
    import_resource_into(root, source, "assets/imported/files")
}
#[cfg(feature = "verification")]
fn import_resource_into(root: &Path, source: &Path, folder: &str) -> Result<String, String> {
    import_resource_transaction(root, source, folder, Ok)
}

#[cfg(any(test, feature = "verification"))]
fn import_resource_transaction<T>(
    root: &Path,
    source: &Path,
    folder: &str,
    commit: impl FnOnce(String) -> Result<T, String>,
) -> Result<T, String> {
    import_resource_at(root, root, source, folder, commit)
}

/// One import owns one fresh nonce directory. The authored files may be
/// staged, but derived textures belong to the persistent project cache.
fn import_resource_at<T>(
    root: &Path,
    cache_root: &Path,
    source: &Path,
    folder: &str,
    commit: impl FnOnce(String) -> Result<T, String>,
) -> Result<T, String> {
    let folder = module_engine_project::normalize_relative(folder)?;
    if folder != "assets" && !folder.starts_with("assets/") {
        return Err("Import folder must belong to assets/".into());
    }
    let extension = source
        .extension()
        .unwrap_or_default()
        .to_string_lossy()
        .to_ascii_lowercase();
    let importer = asset_type_for_extension(&extension)
        .and_then(|asset_type| asset_type.import.as_ref())
        .ok_or("Supported formats: glTF/GLB, PNG/JPEG, Radiance HDR, and WAV/OGG/MP3/FLAC")?
        .importer;
    enum Input {
        Model,
        Texture,
        Encoded(Vec<u8>),
    }
    let input = match importer {
        AssetImporter::Audio => {
            let bytes = module_engine_content::read_import_source(source)?;
            module_engine_host_services::validate_audio_bytes(&extension, &bytes)?;
            Input::Encoded(bytes)
        }
        AssetImporter::Panorama => {
            let bytes = module_engine_content::read_import_source(source)?;
            module_engine_content::decode_panorama(bytes.as_slice())?;
            Input::Encoded(bytes)
        }
        AssetImporter::Model => Input::Model,
        AssetImporter::Texture => Input::Texture,
    };
    let hash = match &input {
        Input::Model | Input::Texture => module_engine_content::import_source_hash(source)?,
        Input::Encoded(bytes) => module_engine_project::hash_bytes(bytes),
    };
    let root = root.canonicalize().map_err(|error| error.to_string())?;
    let parent = root.join(&folder);
    let mut ancestor = parent.as_path();
    while !ancestor.exists() {
        ancestor = ancestor
            .parent()
            .ok_or("Import folder has no project ancestor")?;
    }
    if !ancestor
        .canonicalize()
        .map_err(|error| error.to_string())?
        .starts_with(&root)
    {
        return Err("Import destination leaves project".into());
    }
    fs::create_dir_all(&parent).map_err(|error| error.to_string())?;
    let parent = parent.canonicalize().map_err(|error| error.to_string())?;
    if !parent.starts_with(&root) {
        return Err("Import destination leaves project".into());
    }
    let import_id = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|error| error.to_string())?
        .as_nanos();
    let name = format!("{}-{import_id}", &hash[..16]);
    let directory = format!("{folder}/{name}");
    let owned = parent.join(&name);
    // create_dir is atomic: an occupied directory is never eligible for cleanup.
    fs::create_dir(&owned).map_err(|error| format!("Reserve import directory: {error}"))?;
    let result = (|| {
        let name = source
            .file_name()
            .ok_or("Source has no filename")?
            .to_string_lossy();
        let mut library = module_engine_content::ContentLibrary::new(&root)?;
        let imported = match input {
            Input::Model => {
                let owner = module_engine_content::ContentLibrary::new(cache_root)?;
                library.import_model_with_owner(source, &directory, Some(&owner))
            }
            Input::Texture => library.import_texture(source, &format!("{directory}/{name}")),
            Input::Encoded(bytes) => AssetWorkspace::new(&root, Vec::<String>::new())?
                .write_new_file(&format!("{directory}/{name}"), &bytes),
        }?;
        commit(imported)
    })();
    if let Err(error) = result {
        let cleanup = (|| {
            let resolved = owned.canonicalize().map_err(|error| error.to_string())?;
            if resolved != owned || !resolved.starts_with(&root) || resolved == root {
                return Err("Import cleanup path changed or leaves project".into());
            }
            fs::remove_dir_all(&resolved).map_err(|error| error.to_string())
        })();
        return Err(match cleanup {
            Ok(()) => error,
            Err(cleanup) => format!(
                "{error}; new import cleanup: {cleanup}; {}",
                owned.display()
            ),
        });
    }
    result
}

/// Reproduce the editor's project/file services and real menu interaction, then
/// render/export the relocated imported model. Native dialog cancellation/ABI
/// and guarded command transitions have independent unit tests.
#[cfg(feature = "verification")]
pub(crate) fn verify_workflow(source: &Path, output: &Path) -> Result<serde_json::Value, String> {
    use module_engine_core::{AuthoredObject, Transform, WorldObject};
    use workspace_files::ProjectTemplate;
    let personal_root = crate::ui_capture::diagnostic_personal_root()?;
    let source = source.canonicalize().map_err(|e| e.to_string())?;
    fs::create_dir_all(output).map_err(|e| e.to_string())?;
    let output = output.canonicalize().map_err(|e| e.to_string())?;
    let original_hash = module_engine_project::hash_file(&source)?;
    let document = project::read(&source)?;
    let distribution = crate::distribution::detect(&source, &document, None)?;
    let id = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|e| e.to_string())?
        .as_nanos();
    let case = output.join(format!("case-{id}"));
    fs::create_dir(&case).map_err(|e| e.to_string())?;
    let empty = workspace_files::new_project(
        &source,
        &case.join("empty"),
        &document,
        &distribution,
        ProjectTemplate::Empty,
    )?;
    let arenas = workspace_files::new_project(
        &source,
        &case.join("arenas"),
        &document,
        &distribution,
        ProjectTemplate::TwoArenas,
    )?;
    if empty.document.root != document.root
        || arenas.document.root != document.root
        || empty.document.engine != document.engine
        || arenas.document.engine != document.engine
    {
        return Err("New Project replaced the selected Engine".into());
    }
    let empty_root = empty.path.parent().ok_or("Empty project root missing")?;
    let imported = import_resource(
        empty_root,
        &distribution
            .package_root
            .join("assets/models/demo_crystal.glb"),
    )?;
    let mut edited = empty.document;
    let mut object = AuthoredObject::new(WorldObject {
        id: 1,
        parent: None,
        transform: Transform {
            scale: [2.; 3],
            ..Transform::default()
        },
        color: [255; 4],
    });
    object
        .components
        .insert("mesh".into(), serde_json::json!({"path":imported}));
    let game = edited.game.as_mut().ok_or("New project has no scene")?;
    game.scenes
        .get_mut(&game.entry_scene)
        .ok_or("Entry scene missing")?
        .objects
        .push(object);
    let unassigned = empty_root.join("assets/unassigned-author-note.txt");
    fs::write(
        &unassigned,
        b"not assigned to any scene; preserve on Save As",
    )
    .map_err(|e| e.to_string())?;
    project::save(&empty.path, &edited)?;
    let edited = project::read(&empty.path)?;
    let context = crate::distribution::detect(&empty.path, &edited, None)?;
    let copy = workspace_files::save_as(
        &empty.path,
        &case.join("copy/project.json"),
        &edited,
        &context,
    )?;
    if copy.document != edited {
        return Err("Save As changed author document".into());
    }
    let copy_root = copy.path.parent().ok_or("Copied root missing")?;
    if fs::read(copy_root.join("assets/unassigned-author-note.txt")).map_err(|e| e.to_string())?
        != fs::read(&unassigned).map_err(|e| e.to_string())?
    {
        return Err("Save As lost unassigned author asset".into());
    }
    let mut content = module_engine_content::ContentLibrary::new(copy_root)?;
    let model = content.load_model(&imported)?;
    let copy_context = crate::distribution::detect(&copy.path, &copy.document, None)?;
    let mut host = crate::game_host::new(
        copy.document.clone(),
        copy_root,
        Some(&copy_context.compile_root()?),
        WorldKind::Objects,
    )?;
    host.set_services_enabled(false);
    host.step(1. / 60., &module_engine_core::GameInput::default())?;
    let frame = host.render(640, 480)?;
    // Player rendering omits diagnostic depth readbacks. Compare actual output
    // against the same frame without geometry instead of relying on those stats.
    host.session
        .apply_commands(&[module_engine_core::WorldCommand::Remove { id: 1 }])?;
    let without_model = host.render(640, 480)?;
    let model_pixels = frame
        .rgba
        .as_chunks::<4>()
        .0
        .iter()
        .zip(without_model.rgba.as_chunks::<4>().0.iter())
        .filter(|(model, empty)| model != empty)
        .count();
    if model_pixels == 0 {
        return Err("Imported relocated model did not render".into());
    }
    crate::write_png(&case.join("relocated-model.png"), &frame)?;
    drop(host);
    let mut editor = Editor::new_with_diagnostic_personal_root(
        copy.document.clone(),
        copy.path.clone(),
        copy_context.clone(),
        personal_root,
    );
    editor.workspace = WorkspaceKind::Project;
    editor.playing = false;
    let mut menus = BTreeMap::new();
    for (menu, expected) in [
        ("File", "Open Project"),
        ("Edit", "History / Merge"),
        ("Tools", "Check Project"),
        ("Windows", "Save layouts"),
    ] {
        let ctx = egui::Context::default();
        configure_style(&ctx);
        let raw = || egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                Vec2::new(1500., 900.),
            )),
            focused: true,
            ..Default::default()
        };
        ctx.run_ui(raw(), |ui| editor.draw_workflow_toolbar(ui))
            .drop_without_applying_deltas();
        ctx.run_ui(raw(), |ui| editor.draw_workflow_toolbar(ui))
            .drop_without_applying_deltas();
        let pos = editor
            .workflow
            .menu_rects
            .get(menu)
            .ok_or("Menu rectangle missing")?
            .center();
        let mut input = raw();
        input.events = vec![
            egui::Event::PointerMoved(pos),
            egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed: true,
                modifiers: Modifiers::NONE,
            },
            egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: Modifiers::NONE,
            },
        ];
        ctx.run_ui(input, |ui| editor.draw_workflow_toolbar(ui))
            .drop_without_applying_deltas();
        // A newly opened popup needs a sizing frame before its text is painted.
        ctx.run_ui(raw(), |ui| editor.draw_workflow_toolbar(ui))
            .drop_without_applying_deltas();
        if menu == "Windows" {
            let result = ctx.run_ui(raw(), |ui| editor.draw_workflow_toolbar(ui));
            let point = result.shapes.iter().find_map(|shape| match &shape.shape {
                egui::Shape::Text(text) if text.galley.text() == "Workspaces" => {
                    Some(text.pos + text.galley.size() * 0.5)
                }
                _ => None,
            });
            result.drop_without_applying_deltas();
            let point = point.ok_or("Actual Windows menu did not display Workspaces")?;
            let mut input = raw();
            input.events = vec![
                egui::Event::PointerMoved(point),
                egui::Event::PointerButton {
                    pos: point,
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    modifiers: Modifiers::NONE,
                },
                egui::Event::PointerButton {
                    pos: point,
                    button: egui::PointerButton::Primary,
                    pressed: false,
                    modifiers: Modifiers::NONE,
                },
            ];
            ctx.run_ui(input, |ui| editor.draw_workflow_toolbar(ui))
                .drop_without_applying_deltas();
            ctx.run_ui(raw(), |ui| editor.draw_workflow_toolbar(ui))
                .drop_without_applying_deltas();
        }
        let result = ctx.run_ui(raw(), |ui| editor.draw_workflow_toolbar(ui));
        let visible = result.shapes.iter().any(|shape| matches!(&shape.shape,egui::Shape::Text(text) if text.galley.text().contains(expected)));
        result.drop_without_applying_deltas();
        if !visible {
            return Err(format!("Actual {menu} menu did not display {expected}"));
        }
        menus.insert(menu, true);
    }
    let before = editor.project_layout.panes().len();
    editor.open_window(EditorType::History);
    let opened = editor.project_layout.panes().len();
    editor.open_window(EditorType::History);
    if editor.workspace != WorkspaceKind::Project
        || editor.project_layout.panes().len() != opened
        || opened < before
    {
        return Err("Windows duplicated a pane or changed workspace".into());
    }
    let player = crate::game_package::export(
        &copy.document,
        copy_root,
        &copy_context.package_root,
        &copy_context.compile_root()?,
        &case.join("player"),
    )?;
    let player_doc = crate::game_package::validate_package(&player)?;
    let mut player_host = crate::game_host::new(player_doc, &player, None, WorldKind::Objects)?;
    player_host.set_services_enabled(false);
    player_host.step(1. / 60., &module_engine_core::GameInput::default())?;
    let player_frame = player_host.render(640, 480)?;
    if player_frame.rgba != frame.rgba {
        return Err("Exported player changed relocated model pixels".into());
    }
    crate::write_png(&case.join("player-model.png"), &player_frame)?;
    if module_engine_project::hash_file(&source)? != original_hash {
        return Err("Workflow changed original project".into());
    }
    let report = serde_json::json!({"passed":true,"menus_clicked":menus,"new_templates_preserve_engine":true,
        "copy_retains_author_document":true,"unassigned_asset_copied":true,"imported_model":imported,
        "model_primitives":model.primitives.len(),"model_pixels_changed":model_pixels,
        "windows_reuses_current_workspace":true,"exported_player_pixels_equal":true,"original_project_unchanged":true,
        "case_folder":case,"copy_project":copy.path,"player_folder":player,
        "scope":"Real project services, actual egui menu clicks, Vulkan imported model, precompiled Player. Native picker selection is not automated here."});
    fs::write(
        output.join("workflow-report.json"),
        serde_json::to_vec_pretty(&report).map_err(|e| e.to_string())?,
    )
    .map_err(|e| e.to_string())?;
    Ok(report)
}

#[cfg(test)]
pub(crate) mod workflow_tests {
    use super::*;
    use eframe::egui::{Event, Id, Pos2, Rect, Sense, Vec2};
    use module_engine_core::{WorldKind, demo_document};

    #[test]
    fn shell_toolbar_merges_reference_row_and_keeps_all_commands_reachable_when_narrow() {
        let (fixture, mut editor) = Fixture::new(false);
        editor.playing = false;
        let document = editor.document.clone();
        let bytes = fs::read(&fixture.path).unwrap();
        for long_dirty in [false, true] {
            editor.document = document.clone();
            if long_dirty {
                editor.document.name = "A long authored project name ".repeat(8);
            }
            let expected = editor.document.clone();
            let history = editor.history.current_id();
            for width in [1580., 1100., 640., 320.] {
                let ctx = egui::Context::default();
                editor_ui::configure(&ctx);
                let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(width, 480.));
                for _ in 0..2 {
                    let output = ctx.run_ui(
                        egui::RawInput {
                            screen_rect: Some(screen),
                            focused: true,
                            ..Default::default()
                        },
                        |ui| editor.draw_workflow_toolbar(ui),
                    );
                    output.drop_without_applying_deltas();
                }
                let targets: Vec<_> = ["PlayPause", "Stop", "Restart", "Save"]
                    .into_iter()
                    .map(|name| {
                        let rect = editor.workflow.command_targets[name];
                        assert!(
                            screen.contains_rect(rect),
                            "{name} at width {width}: {rect:?}"
                        );
                        rect
                    })
                    .collect();
                for (index, rect) in targets.iter().enumerate() {
                    for other in targets.iter().skip(index + 1) {
                        assert!(
                            !rect.intersects(*other),
                            "Overlapping command hit areas at {width}"
                        );
                    }
                }
                if width < editor_ui::COMPACT_HOST_WIDTH {
                    assert!(screen.contains_rect(editor.workflow.menu_rects["Menu"]));
                } else {
                    for menu in ["File", "Edit", "Tools", "Windows"] {
                        assert!(screen.contains_rect(editor.workflow.menu_rects[menu]));
                    }
                }
                if width == 1580. {
                    let menu = editor.workflow.menu_rects["File"];
                    assert!(
                        (menu.center().y - targets[0].center().y).abs() <= 1.,
                        "File and playback need one row at {width}, dirty={long_dirty}, menu={menu:?}, buttons={targets:?}"
                    );
                    assert!((targets[0].center().y - targets[3].center().y).abs() <= 1.);
                }
                assert_eq!(editor.document, expected);
                assert_eq!(editor.history.current_id(), history);
                assert_eq!(fs::read(&fixture.path).unwrap(), bytes);
                assert!(!editor.history.can_undo());
            }
        }
    }

    #[cfg(feature = "verification")]
    #[test]
    fn verification_new_project_form_only_keeps_document_history_and_picker_idle() {
        let (fixture, mut editor) = Fixture::new(true);
        let document = editor.document.clone();
        let history = editor.history.current_id();
        let bytes = fs::read(&fixture.path).unwrap();
        editor.show_verification_view("new-project-dialog").unwrap();
        assert!(editor.workflow.new_project_dialog.is_some());
        assert!(editor.workflow.job.is_none() && editor.workflow.guard.is_none());
        assert!(editor.workflow.picker_requests.is_empty());
        assert_eq!(editor.document, document);
        assert_eq!(editor.history.current_id(), history);
        assert_eq!(fs::read(&fixture.path).unwrap(), bytes);
        assert!(!editor.has_unsaved_work());
    }

    #[cfg(feature = "verification")]
    #[test]
    fn verification_unsaved_guard_is_a_local_draft_without_publication_or_picker() {
        let (fixture, mut editor) = Fixture::new(true);
        let document = editor.document.clone();
        let history = editor.history.current_id();
        let bytes = fs::read(&fixture.path).unwrap();
        editor.show_verification_view("unsaved-dialog").unwrap();
        assert!(matches!(editor.workflow.guard, Some(Action::Quit)));
        assert!(editor.json_dirty && editor.workflow.job.is_none());
        assert!(editor.workflow.picker_requests.is_empty());
        assert_eq!(editor.document, document);
        assert_eq!(editor.history.current_id(), history);
        assert_eq!(fs::read(&fixture.path).unwrap(), bytes);
        editor.cancel_guard();
        assert!(editor.workflow.guard.is_none());
    }

    #[test]
    fn shell_compact_menu_exposes_the_same_four_groups_without_authoring_changes() {
        for width in [733., 320.] {
            let (fixture, mut editor) = Fixture::new(true);
            let ctx = egui::Context::default();
            editor_ui::configure(&ctx);
            let document = editor.document.clone();
            let bytes = fs::read(&fixture.path).unwrap();
            let mut draw = |events| {
                let output = ctx.run_ui(
                    egui::RawInput {
                        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(width, 700.))),
                        focused: true,
                        events,
                        ..Default::default()
                    },
                    |ui| editor.draw_workflow_toolbar(ui),
                );
                output.drop_without_applying_deltas();
                editor.workflow.menu_rects.clone()
            };
            draw(vec![]);
            let menu = draw(vec![])["Menu"].center();
            for pressed in [true, false] {
                draw(vec![
                    Event::PointerMoved(menu),
                    Event::PointerButton {
                        pos: menu,
                        button: egui::PointerButton::Primary,
                        pressed,
                        modifiers: Default::default(),
                    },
                ]);
            }
            let menus = draw(vec![]);
            for label in ["File", "Edit", "Tools", "Windows"] {
                assert!(
                    menus.contains_key(label),
                    "Missing compact {label} at {width}"
                );
            }
            assert_eq!(editor.document, document);
            assert_eq!(fs::read(&fixture.path).unwrap(), bytes);
        }
    }

    pub(crate) fn save_fixture(editor: &mut Editor) -> bool {
        editor.save_workflow()
    }

    pub(crate) struct Fixture {
        owner: PathBuf,
        pub(crate) root: PathBuf,
        pub(crate) path: PathBuf,
    }
    impl Fixture {
        pub(crate) fn new(game: bool) -> (Self, Editor) {
            let base = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../.work/test-temp");
            fs::create_dir_all(&base).unwrap();
            let stamp = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos();
            let owner = base.join(format!("editor-workflow-{}-{stamp}", std::process::id()));
            fs::create_dir(&owner).unwrap();
            let owner = owner.canonicalize().unwrap();
            let root = owner.join("project");
            fs::create_dir(&root).unwrap();
            let installation = owner.join("engine");
            crate::distribution::copy_native_fixture(&installation);
            let path = root.join("project.json");
            let mut document = demo_document(WorldKind::Objects);
            if game {
                document.game = Some(module_engine_editor_composition::two_arenas::demo_project());
            }
            crate::engine_profiles::finish_template(
                &mut document,
                if game {
                    crate::engine_profiles::ProfileKind::Arpg
                } else {
                    crate::engine_profiles::ProfileKind::Neutral
                },
                &installation,
            )
            .unwrap();
            crate::distribution::write_full_manifest(&installation, &document).unwrap();
            let checkout = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
            if let Some(game) = &document.game {
                for path in game.audio_cues.values() {
                    let target = root.join(path);
                    fs::create_dir_all(target.parent().unwrap()).unwrap();
                    fs::copy(checkout.join(path), target).unwrap();
                }
            }
            let distribution = crate::distribution::detect(
                &installation.join("project.json"),
                &document,
                Some(crate::distribution::DistributionProfile::Full),
            )
            .unwrap();
            assert!(
                distribution.can_author_engine(),
                "{:?}",
                distribution.source_status.diagnostics
            );
            assert_eq!(distribution.package_root, installation);
            fs::write(
                crate::distribution::project_binding_path(&path).unwrap(),
                serde_json::to_vec_pretty(
                    &crate::distribution::ProjectEngineBinding::from_distribution(&distribution)
                        .unwrap(),
                )
                .unwrap(),
            )
            .unwrap();
            crate::project::save(&path, &document).unwrap();
            let document = crate::project::read(&path).unwrap();
            let mut editor = Editor::new(document, path.clone());
            editor.playing = false;
            assert!(editor.can_author_engine());
            assert_eq!(
                editor.distribution.as_ref().unwrap().package_root,
                installation
            );
            (Self { owner, root, path }, editor)
        }
        /// Publish a sibling input with the same explicit Full binding, independent of CWD.
        pub(crate) fn bound_document(&self, name: &str, document: &GraphDocument) -> PathBuf {
            assert!(name.ends_with(".json") && !name.contains(['/', '\\', ':']));
            let path = self.root.join(name);
            assert!(!path.exists());
            project::save(&path, document).unwrap();
            let source = crate::distribution::project_binding_path(&self.path).unwrap();
            let binding = crate::distribution::project_binding_path(&path).unwrap();
            fs::copy(&source, &binding).unwrap();
            assert_eq!(fs::read(&source).unwrap(), fs::read(&binding).unwrap());
            let opened = project::open(&path).unwrap();
            assert_eq!(&opened, document);
            let context = crate::distribution::detect(&path, &opened, None).unwrap();
            assert!(context.can_author_engine());
            assert_eq!(context.package_root, self.owner.join("engine"));
            path
        }

        /// A stock authored Empty project, with its published source generation accepted.
        /// Graph-only fixtures deliberately remain available to the existing decoder tests.
        pub(crate) fn empty_game() -> (Self, Editor) {
            let (fixture, mut editor) = Self::new(false);
            let document = workspace_files::template_document(
                &editor.document,
                workspace_files::ProjectTemplate::Empty,
                editor.distribution.as_ref().unwrap(),
            )
            .unwrap();
            project::save(&fixture.path, &document).unwrap();
            assert!(
                editor.load_workflow(fixture.path.clone()),
                "{}",
                editor.status
            );
            assert!(editor.document.game.is_some());
            (fixture, editor)
        }
    }
    impl Drop for Fixture {
        fn drop(&mut self) {
            // Only this test's uniquely created directory is eligible for cleanup.
            let allowed = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                .join("../../.work/test-temp")
                .canonicalize()
                .unwrap();
            if let Ok(owner) = self.owner.canonicalize() {
                assert!(owner.starts_with(&allowed));
                assert!(
                    owner
                        .file_name()
                        .unwrap()
                        .to_string_lossy()
                        .starts_with("editor-workflow-")
                );
                let _ = fs::remove_dir_all(owner);
            }
        }
    }

    fn assert_copy_candidate(actual: &GraphDocument, expected: &GraphDocument) {
        let mut content = actual.clone();
        if let Some(original) = &expected.game {
            let game = content.game.as_mut().expect("Copied game missing");
            assert!(!game.scene_assets.is_empty());
            assert!(game.scene_assets.keys().eq(original.scenes.keys()));
            for (id, old) in &original.scene_assets {
                assert_eq!(game.scene_assets[id].id, old.id);
            }
            game.scene_assets = original.scene_assets.clone();
        }
        assert!(
            content == *expected,
            "Authored content changed beyond explicit scene-file storage metadata"
        );
    }
    #[test]
    fn recent_projects_save_load_is_isolated_per_test_editor() {
        let (fixture, mut first) = Fixture::new(false);
        let first_path = first.workflow.recent_path.clone().unwrap();
        assert!(first_path.starts_with(first.test_personal_settings.path()));
        assert_ne!(
            first_path,
            first
                .distribution
                .as_ref()
                .unwrap()
                .package_root
                .join(".user/editor-recent-projects.json")
        );
        let additional_project = fixture.root.join("another-project.json");
        fs::write(&additional_project, b"{}").unwrap();
        first.path = additional_project.to_string_lossy().into_owned();
        first.remember_project();
        let written: RecentProjects =
            serde_json::from_slice(&fs::read(&first_path).unwrap()).unwrap();
        assert_eq!(written.version, 1);
        assert_eq!(written.paths[0], additional_project.canonicalize().unwrap());
        first.workflow.recent = RecentProjects::default();
        first.path = fixture.path.to_string_lossy().into_owned();
        first.initialize_workflow();
        assert!(
            first
                .workflow
                .recent
                .paths
                .contains(&additional_project.canonicalize().unwrap())
        );
        assert_eq!(
            first.workflow.recent.paths[0],
            fixture.path.canonicalize().unwrap()
        );
        let mut second = Editor::new(first.document.clone(), fixture.path.clone());
        let second_path = second.workflow.recent_path.clone().unwrap();
        assert_ne!(first_path, second_path);
        assert!(second_path.starts_with(second.test_personal_settings.path()));
        second.initialize_workflow();
        assert_eq!(
            second.workflow.recent.paths,
            vec![fixture.path.canonicalize().unwrap()]
        );
        assert!(first_path.is_file() && second_path.is_file());
    }

    fn material_drafts_fixture() -> (Fixture, Editor, Vec<(String, PathBuf)>) {
        let (fixture, mut editor) = Fixture::new(false);
        let ctx = egui::Context::default();
        for name in ["A", "B"] {
            editor.request_asset_action(
                BrowserAction::NewMaterial {
                    path: format!("assets/{name}.material"),
                },
                &ctx,
            );
            complete_asset_job(&mut editor, &ctx);
        }
        let manifest = AssetManifest::from_value(&editor.document.asset_manifest).unwrap();
        let entries = manifest
            .assets
            .iter()
            .filter(|(_, entry)| entry.path.ends_with(".material"))
            .map(|(id, entry)| (id.clone(), fixture.root.join(&entry.path)))
            .collect::<Vec<_>>();
        assert_eq!(entries.len(), 2);
        let document = editor.document.clone();
        for ((id, _), roughness) in entries.iter().zip([0.25, 0.75]) {
            editor
                .assets
                .test_material_details(&fixture.root)
                .test_edit(&document, id, roughness);
        }
        (fixture, editor, entries)
    }

    #[test]
    fn material_drafts_guard_every_transition_and_save_even_when_hidden() {
        let (fixture, mut editor, _) = material_drafts_fixture();
        let ctx = egui::Context::default();
        let before = editor.document.clone();
        let saved = fs::read(&fixture.path).unwrap();
        editor.assets.test_material_details(&fixture.root).hide();
        assert_eq!(editor.assets.material_draft_labels().len(), 2);
        assert!(
            editor
                .checkpoint_restore_blocker()
                .unwrap()
                .contains("material drafts")
        );
        for action in [
            Action::Open,
            Action::OpenPath(fixture.path.clone()),
            Action::OpenPath(fixture.root.join("missing.json")),
            Action::New(workspace_files::ProjectTemplate::Empty),
            Action::Quit,
            Action::Check,
        ] {
            editor.request_action(action, &ctx);
            assert!(editor.workflow.guard.is_some());
            editor.resolve_guard(1, &ctx);
            assert!(
                editor.workflow.guard.is_some(),
                "Don't save cannot erase a material draft"
            );
            editor.resolve_guard(0, &ctx);
            assert!(
                editor.workflow.guard.is_some(),
                "Save cannot silently apply a material draft"
            );
            editor.resolve_guard(2, &ctx);
            assert!(editor.workflow.guard.is_none());
            assert_eq!(editor.document, before);
            assert_eq!(editor.path, fixture.path.to_string_lossy());
            assert_eq!(editor.assets.material_draft_labels().len(), 2);
            assert_eq!(fs::read(&fixture.path).unwrap(), saved);
        }
        for command in [Command::Save, Command::SaveAs] {
            editor.dispatch_command(command, &ctx);
            assert!(editor.workflow.job.is_none());
            assert!(editor.workflow.report.contains("material drafts"));
            editor.workflow.show_report = false;
        }
        assert!(editor.file_operation_candidate().is_err());
        let mut input = egui::RawInput::default();
        input
            .viewports
            .get_mut(&egui::ViewportId::ROOT)
            .unwrap()
            .events
            .push(egui::ViewportEvent::Close);
        ctx.run_ui(input, |ui| editor.workflow_frame(ui.ctx()))
            .drop_without_applying_deltas();
        assert!(matches!(editor.workflow.guard, Some(Action::Quit)));
        assert!(!editor.workflow.allow_close);
        editor.resolve_guard(2, &ctx);
        assert_eq!(editor.assets.material_draft_labels().len(), 2);
    }

    #[test]
    fn material_drafts_discard_resolves_only_selected_draft_and_failed_open_keeps_document() {
        let (fixture, mut editor, entries) = material_drafts_fixture();
        let ctx = egui::Context::default();
        editor.assets.test_material_details(&fixture.root).hide();
        editor
            .assets
            .test_material_details(&fixture.root)
            .discard_draft(&entries[0].0);
        assert_eq!(editor.assets.material_draft_labels().len(), 1);
        assert!(editor.has_unsaved_work());
        assert!(editor.file_operation_candidate().is_err());
        editor
            .assets
            .test_material_details(&fixture.root)
            .discard_draft(&entries[1].0);
        assert!(!editor.has_unsaved_work());
        let before = editor.document.clone();
        editor.request_action(Action::OpenPath(fixture.root.join("missing.json")), &ctx);
        assert_eq!(editor.document, before);
        assert_eq!(editor.path, fixture.path.to_string_lossy());
        assert!(editor.workflow.show_report);
        for (_, path) in entries {
            assert_eq!(
                serde_json::from_slice::<serde_json::Value>(&fs::read(path).unwrap()).unwrap(),
                serde_json::json!({"schema_version":1})
            );
        }
    }

    #[test]
    fn material_drafts_apply_one_keeps_second_and_advances_document_revision() {
        let (fixture, mut editor, entries) = material_drafts_fixture();
        let ctx = egui::Context::default();
        let revision = editor.document_revision;
        let second = fs::read(&entries[1].1).unwrap();
        let action = editor
            .assets
            .test_material_details(&fixture.root)
            .test_apply(&entries[0].0);
        editor.request_asset_action(action, &ctx);
        assert!(editor.workflow.guard.is_none());
        assert!(editor.workflow.job.is_some());
        // Completion must acknowledge the accepted draft even with Details hidden.
        editor.assets.test_material_details(&fixture.root).hide();
        complete_asset_job(&mut editor, &ctx);
        assert!(editor.document_revision > revision);
        assert_eq!(editor.assets.material_draft_labels().len(), 1);
        assert!(editor.has_unsaved_work());
        assert_eq!(fs::read(&entries[1].1).unwrap(), second);
        let applied: serde_json::Value =
            serde_json::from_slice(&fs::read(&entries[0].1).unwrap()).unwrap();
        assert_eq!(applied["roughness"], 0.25);
    }

    #[test]
    fn material_drafts_apply_requires_explicit_save_for_other_author_edits() {
        let (fixture, mut editor, entries) = material_drafts_fixture();
        let ctx = egui::Context::default();
        let bytes = fs::read(&fixture.path).unwrap();
        let material = fs::read(&entries[0].1).unwrap();
        edit_name(&mut editor);
        let action = editor
            .assets
            .test_material_details(&fixture.root)
            .test_apply(&entries[0].0);
        editor.request_asset_action(action, &ctx);
        assert!(editor.applying_material());
        assert!(editor.workflow.job.is_none());
        assert_eq!(fs::read(&fixture.path).unwrap(), bytes);
        editor.resolve_guard(2, &ctx);
        assert_eq!(editor.assets.material_draft_labels().len(), 2);
        assert_eq!(fs::read(&entries[0].1).unwrap(), material);
        let action = editor
            .assets
            .test_material_details(&fixture.root)
            .test_apply(&entries[0].0);
        editor.request_asset_action(action, &ctx);
        for _ in 0..3 {
            ctx.run_ui(egui::RawInput::default(), |ui| {
                editor.workflow_frame(ui.ctx())
            })
            .drop_without_applying_deltas();
        }
        editor.resolve_guard(0, &ctx);
        complete_asset_job(&mut editor, &ctx);
        assert_eq!(
            crate::project::read(&fixture.path).unwrap().name,
            "Unsaved working scene"
        );
        assert_eq!(editor.assets.material_draft_labels().len(), 1);
    }

    #[test]
    fn material_drafts_discard_revokes_guarded_apply_after_idle_frames() {
        let (fixture, mut editor, entries) = material_drafts_fixture();
        let ctx = egui::Context::default();
        let project = fs::read(&fixture.path).unwrap();
        let first = fs::read(&entries[0].1).unwrap();
        let second = fs::read(&entries[1].1).unwrap();
        edit_name(&mut editor);
        let action = editor
            .assets
            .test_material_details(&fixture.root)
            .test_apply(&entries[0].0);
        editor.request_asset_action(action, &ctx);
        for _ in 0..3 {
            ctx.run_ui(egui::RawInput::default(), |ui| {
                editor.workflow_frame(ui.ctx())
            })
            .drop_without_applying_deltas();
        }
        assert!(editor.applying_material());
        // The same callback is used by the guard's per-material Discard button.
        editor.discard_material_draft(&(("test".into(), 1), entries[0].0.clone()));
        assert!(editor.workflow.guard.is_none());
        assert_eq!(editor.assets.material_draft_labels().len(), 1);
        // A stale continuation cannot publish the withdrawn payload.
        editor.resolve_guard(0, &ctx);
        assert!(editor.workflow.job.is_none());
        assert_eq!(fs::read(&fixture.path).unwrap(), project);
        assert_eq!(fs::read(&entries[0].1).unwrap(), first);
        assert_eq!(fs::read(&entries[1].1).unwrap(), second);
        editor
            .assets
            .test_material_details(&fixture.root)
            .discard_draft(&entries[1].0);
        editor.resolve_guard(0, &ctx);
        assert_eq!(fs::read(&fixture.path).unwrap(), project);
        assert!(editor.save_workflow());
        assert_eq!(fs::read(&entries[0].1).unwrap(), first);
    }

    #[test]
    fn material_drafts_canceled_apply_cannot_acknowledge_a_newer_draft_in_another_pane() {
        for escape in [false, true] {
            let (fixture, mut editor, entries) = material_drafts_fixture();
            let ctx = egui::Context::default();
            let id = &entries[0].0;
            let original_project = fs::read(&fixture.path).unwrap();
            let original_material = fs::read(&entries[0].1).unwrap();
            let other_material = fs::read(&entries[1].1).unwrap();
            editor
                .assets
                .test_material_details(&fixture.root)
                .discard_draft(&entries[1].0);
            let document = editor.document.clone();
            editor
                .assets
                .test_material_details(&fixture.root)
                .test_edit(&document, id, 0.92);
            edit_name(&mut editor);
            let action = editor
                .assets
                .test_material_details(&fixture.root)
                .test_apply(id);
            editor.request_asset_action(action, &ctx);
            assert!(editor.applying_material());
            if escape {
                ctx.run_ui(egui::RawInput::default(), |ui| {
                    editor.draw_workflow_modals(ui.ctx())
                })
                .drop_without_applying_deltas();
                let input = egui::RawInput {
                    events: vec![Event::Key {
                        key: Key::Escape,
                        physical_key: None,
                        pressed: true,
                        repeat: false,
                        modifiers: Modifiers::NONE,
                    }],
                    ..Default::default()
                };
                ctx.run_ui(input, |ui| editor.draw_workflow_modals(ui.ctx()))
                    .drop_without_applying_deltas();
            } else {
                editor.resolve_guard(2, &ctx);
            }
            assert!(
                editor.workflow.guard.is_none(),
                "Cancel or Escape closes the decision"
            );
            assert!(
                !editor
                    .assets
                    .test_material_details(&fixture.root)
                    .test_pending(id),
                "a canceled request has no pending acknowledgement"
            );
            assert_eq!(fs::read(&fixture.path).unwrap(), original_project);
            assert_eq!(fs::read(&entries[0].1).unwrap(), original_material);
            // A stale decision cannot even save other authored edits.
            editor.resolve_guard(0, &ctx);
            assert_eq!(fs::read(&fixture.path).unwrap(), original_project);
            // Controls can now change pane1 after its canceled request.
            editor
                .assets
                .test_material_details(&fixture.root)
                .test_edit(&document, id, 0.50);
            // A separate pane edits the same asset to the canceled request's bytes.
            editor
                .assets
                .test_material_details_for_pane(&fixture.root, 2)
                .test_edit(&document, id, 0.92);
            let action = editor
                .assets
                .test_material_details_for_pane(&fixture.root, 2)
                .test_apply(id);
            editor.request_asset_action(action, &ctx);
            for _ in 0..3 {
                ctx.run_ui(egui::RawInput::default(), |ui| {
                    editor.workflow_frame(ui.ctx())
                })
                .drop_without_applying_deltas();
            }
            editor.resolve_guard(0, &ctx);
            complete_asset_job(&mut editor, &ctx);
            let published: serde_json::Value =
                serde_json::from_slice(&fs::read(&entries[0].1).unwrap()).unwrap();
            assert_eq!(published["roughness"], 0.92);
            assert_eq!(
                editor
                    .assets
                    .test_material_details(&fixture.root)
                    .test_roughness(id),
                Some(0.50)
            );
            assert_eq!(
                editor
                    .assets
                    .test_material_details_for_pane(&fixture.root, 2)
                    .test_roughness(id),
                Some(0.92)
            );
            assert_eq!(
                editor
                    .assets
                    .test_material_details(&fixture.root)
                    .pending_drafts()
                    .len(),
                1,
                "pane1's unpublished 0.50 must stay dirty after pane2 publishes 0.92"
            );
            assert!(
                editor
                    .assets
                    .test_material_details_for_pane(&fixture.root, 2)
                    .pending_drafts()
                    .is_empty()
            );
            assert!(
                !editor
                    .assets
                    .test_material_details_for_pane(&fixture.root, 2)
                    .test_pending(id)
            );
            assert_eq!(fs::read(&entries[1].1).unwrap(), other_material);
            assert!(editor.has_unsaved_work());
        }
    }

    #[test]
    fn material_drafts_failed_apply_and_write_keep_both_drafts() {
        let (fixture, mut editor, entries) = material_drafts_fixture();
        let ctx = egui::Context::default();
        let before = editor.document.clone();
        let mut action = editor
            .assets
            .test_material_details(&fixture.root)
            .test_apply(&entries[0].0);
        if let BrowserAction::SaveMaterial { expected_hash, .. } = &mut action {
            *expected_hash = "stale".into();
        }
        editor.request_asset_action(action, &ctx);
        let start = Instant::now();
        while editor.workflow.job.is_some() {
            assert!(start.elapsed().as_secs() < 15);
            ctx.run_ui(egui::RawInput::default(), |ui| {
                editor.workflow_frame(ui.ctx())
            })
            .drop_without_applying_deltas();
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert!(editor.workflow.show_report);
        assert_eq!(editor.document, before);
        assert_eq!(editor.assets.material_draft_labels().len(), 2);
        editor.workflow.show_report = false;
        let blocked = fixture.root.join("blocked.json");
        fs::create_dir(&blocked).unwrap();
        editor.path = blocked.to_string_lossy().into_owned();
        let action = editor
            .assets
            .test_material_details(&fixture.root)
            .test_apply(&entries[0].0);
        editor.request_asset_action(action, &ctx);
        assert!(editor.workflow.job.is_none());
        assert_eq!(editor.document, before);
        assert_eq!(editor.assets.material_draft_labels().len(), 2);
        assert!(editor.workflow.show_report);
        editor.path = fixture.path.to_string_lossy().into_owned();
        editor.workflow.show_report = false;
        let action = editor
            .assets
            .test_material_details(&fixture.root)
            .test_apply(&entries[0].0);
        editor.request_asset_action(action, &ctx);
        complete_asset_job(&mut editor, &ctx);
        assert_eq!(editor.assets.material_draft_labels().len(), 1);
    }

    fn edit_name(editor: &mut Editor) {
        editor.document.name = "Unsaved working scene".into();
        editor.changed(false);
    }
    pub(crate) fn complete_asset_job(editor: &mut Editor, ctx: &egui::Context) {
        let started = Instant::now();
        while editor.workflow.job.is_some() {
            assert!(
                started.elapsed() < std::time::Duration::from_secs(15),
                "asset job timed out"
            );
            let result = ctx.run_ui(egui::RawInput::default(), |ui| {
                editor.workflow_frame(ui.ctx())
            });
            result.drop_without_applying_deltas();
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert!(!editor.workflow.show_report, "{}", editor.workflow.report);
    }
    #[test]
    fn asset_save_guard_cancel_and_file_undo_redo_share_one_boundary() {
        let (fixture, mut editor) = Fixture::new(true);
        let ctx = egui::Context::default();
        fs::create_dir_all(fixture.root.join("assets")).unwrap();
        fs::write(fixture.root.join("assets/note.txt"), b"author note").unwrap();
        let service = AssetWorkspace::new(&fixture.root, Vec::<String>::new()).unwrap();
        let infos = service.synchronize(&mut editor.document).unwrap();
        let id = infos
            .iter()
            .find(|i| i.path == "assets/note.txt")
            .unwrap()
            .id
            .clone();
        assert!(editor.save_workflow());
        edit_name(&mut editor);
        let action = BrowserAction::Rename {
            id,
            name: "renamed.txt".into(),
        };
        editor.request_asset_action(action.clone(), &ctx);
        assert!(matches!(
            editor.workflow.guard,
            Some(Action::Asset(_) | Action::Scene(_))
        ));
        editor.resolve_guard(2, &ctx);
        assert!(fixture.root.join("assets/note.txt").is_file());
        assert!(!fixture.root.join("assets/renamed.txt").exists());
        editor.request_asset_action(action, &ctx);
        editor.resolve_guard(0, &ctx);
        complete_asset_job(&mut editor, &ctx);
        assert!(fixture.root.join("assets/renamed.txt").is_file());
        assert!(!fixture.root.join("assets/note.txt").exists());
        assert_eq!(project::read(&fixture.path).unwrap(), editor.document);
        let accepted = editor.document.clone();
        assert!(editor.save_workflow()); // Save preserves the filesystem journal.
        editor.undo();
        assert!(fixture.root.join("assets/note.txt").is_file());
        assert!(!fixture.root.join("assets/renamed.txt").exists());
        assert_eq!(project::read(&fixture.path).unwrap(), editor.document);
        editor.redo();
        assert_eq!(editor.document, accepted);
        assert!(fixture.root.join("assets/renamed.txt").is_file());
        fs::write(fixture.root.join("assets/renamed.txt"), b"external edit").unwrap();
        let cursor = editor.history.cursor();
        editor.undo();
        assert_eq!(editor.history.cursor(), cursor);
        assert_eq!(editor.document, accepted);
        assert_eq!(
            fs::read(fixture.root.join("assets/renamed.txt")).unwrap(),
            b"external edit"
        );
    }
    #[test]
    fn saved_version_refusal_preserves_redo_and_acceptance_creates_a_single_step() {
        let (fixture, mut editor) = Fixture::new(false);
        let original = editor.document.clone();
        edit_name(&mut editor);
        editor.undo();
        assert_eq!(editor.document, original);
        let cursor = editor.history.cursor();
        let redo = editor.history.redo_id();
        assert!(redo.is_some());
        let revision = editor.document_revision;
        let mut version = original.clone();
        version.name = "Restored version".into();
        editor.json_draft = "{".into();
        editor.json_dirty = true;
        assert!(editor.restore_saved_version(&version).is_err());
        assert_eq!(editor.json_draft, "{");
        editor.json_dirty = false;
        let mut missing = version.clone();
        let absent = fixture.root.join("assets/absent.png");
        fs::create_dir_all(absent.parent().unwrap()).unwrap();
        fs::write(&absent, b"asset bytes").unwrap();
        let mut manifest = AssetManifest::default();
        manifest
            .register("absent", "assets/absent.png", &fixture.root)
            .unwrap();
        missing.asset_manifest = serde_json::to_value(manifest).unwrap();
        fs::remove_file(&absent).unwrap();
        assert!(editor.restore_saved_version(&missing).is_err());
        assert_eq!(editor.document, original);
        assert_eq!(editor.document_revision, revision);
        assert_eq!(editor.history.cursor(), cursor);
        assert_eq!(editor.history.redo_id(), redo);
        editor.restore_saved_version(&version).unwrap();
        assert_eq!(editor.history.cursor(), cursor + 1);
        assert_eq!(editor.document, version);
        editor.undo();
        assert_eq!(editor.document, original);
    }

    #[test]
    fn late_json_draft_rejects_the_file_job_before_it_can_acknowledge_a_new_version() {
        let (fixture, mut editor) = Fixture::new(false);
        let ctx = egui::Context::default();
        editor.perform_asset_action(
            BrowserAction::NewFolder {
                path: "assets/pending".into(),
            },
            &ctx,
        );
        assert!(editor.workflow.job.is_some(), "{}", editor.status);
        let before = editor.document.clone();
        let cursor = editor.history.cursor();
        let saved = editor.workflow.saved.clone();
        editor.json_draft = "{".into();
        editor.json_dirty = true;
        drain_file_job(&mut editor, &ctx);
        assert!(editor.workflow.show_report, "{}", editor.status);
        assert!(
            editor.workflow.report.contains("JSON"),
            "{}",
            editor.workflow.report
        );
        assert!(editor.json_dirty);
        assert_eq!(editor.json_draft, "{");
        assert_eq!(editor.document, before);
        assert_eq!(editor.history.cursor(), cursor);
        assert_eq!(editor.workflow.saved, saved);
        assert!(!fixture.root.join("assets/pending").exists());
        assert_eq!(project::read(&fixture.path).unwrap(), before);
    }

    #[test]
    fn folder_transaction_has_undo_even_when_project_json_is_identical() {
        let (fixture, mut editor) = Fixture::new(true);
        let ctx = egui::Context::default();
        fs::create_dir_all(fixture.root.join("assets")).unwrap();
        AssetWorkspace::new(&fixture.root, Vec::<String>::new())
            .unwrap()
            .synchronize(&mut editor.document)
            .unwrap();
        assert!(editor.save_workflow());
        let before = editor.document.clone();
        editor.request_asset_action(
            BrowserAction::NewFolder {
                path: "assets/models".into(),
            },
            &ctx,
        );
        complete_asset_job(&mut editor, &ctx);
        assert_eq!(editor.document, before);
        assert!(fixture.root.join("assets/models").is_dir());
        editor.undo();
        assert!(!fixture.root.join("assets/models").exists());
        assert_eq!(editor.document, before);
        editor.redo();
        assert!(fixture.root.join("assets/models").is_dir());
    }

    fn preservation_cases() -> Vec<(&'static str, serde_json::Value, Vec<u8>)> {
        vec![
            ("literal.key", serde_json::Value::Null, vec![]),
            (
                "0",
                serde_json::json!([null, false, {"literal.key": 7}]),
                vec![0, 255, 1, 0],
            ),
            ("", serde_json::json!({}), b"author\r\nbytes\n".to_vec()),
            ("a/b", serde_json::json!([]), vec![0, 255, 1, 0]),
            ("a~b", serde_json::json!(""), vec![]),
            (
                "имя-😀",
                serde_json::json!({"0": null, "nested": {"key": true}}),
                b"author\r\nbytes\n".to_vec(),
            ),
        ]
    }

    fn preservation_archive(key: &str, value: serde_json::Value) -> serde_json::Value {
        let mut payload = serde_json::Map::new();
        payload.insert(key.into(), value);
        payload.insert("foreign-id".into(), serde_json::json!("foreign-stable-id"));
        payload.insert("nested".into(), serde_json::json!({"literal": {"key": 11}}));
        serde_json::Value::Object(payload)
    }

    fn preservation_asset_fixture(
        archive: serde_json::Value,
        bytes: &[u8],
    ) -> (Fixture, Editor, String, String) {
        let (fixture, mut editor) = Fixture::new(false);
        fs::create_dir_all(fixture.root.join("assets")).unwrap();
        fs::write(fixture.root.join("assets/original.bin"), bytes).unwrap();
        fs::write(
            fixture.root.join("assets/untouched.bin"),
            b"unrelated author bytes",
        )
        .unwrap();
        editor
            .document
            .legacy_archive
            .insert("foreign.namespace".into(), archive.clone());
        editor
            .document
            .properties
            .inactive
            .global
            .insert("foreign.namespace".into(), archive);
        let workspace = AssetWorkspace::new(&fixture.root, Vec::<String>::new()).unwrap();
        let infos = workspace.synchronize(&mut editor.document).unwrap();
        let id = infos
            .iter()
            .find(|info| info.path == "assets/original.bin")
            .unwrap()
            .id
            .clone();
        let untouched = infos
            .iter()
            .find(|info| info.path == "assets/untouched.bin")
            .unwrap()
            .id
            .clone();
        editor.changed(false);
        assert!(editor.save_workflow(), "{}", editor.status);
        (fixture, editor, id, untouched)
    }

    #[test]
    fn first_history_group_motion_measurement() {
        use crate::canvas::CanvasAction;
        for payload in [8_192, 262_144] {
            for count in [1, 20, 100] {
                let (_fixture, mut editor) = Fixture::new(false);
                editor
                    .document
                    .legacy_archive
                    .insert("weight".into(), serde_json::json!("x".repeat(payload)));
                let prototype = editor.document.root.nodes[0].clone();
                editor.document.root.edges.clear();
                editor.document.root.nodes = (0..count)
                    .map(|index| {
                        let mut node = prototype.clone();
                        node.id = format!("motion-{index}");
                        node
                    })
                    .collect();
                editor.history =
                    module_engine_project::SnapshotHistory::new(editor.document.clone(), 200);
                assert!(editor.can_author_engine());
                let before = editor.document.clone();
                let revision = editor.document_revision;
                let mut elapsed = Vec::new();
                for frame in 0..20 {
                    let actions = (0..count)
                        .map(|index| {
                            CanvasAction::Move(
                                format!("motion-{index}"),
                                [frame as f32 + 1., index as f32],
                            )
                        })
                        .collect();
                    let started = Instant::now();
                    editor.authoring_intent = true;
                    editor.engine_actions(actions);
                    editor.authoring_intent = false;
                    elapsed.push(started.elapsed().as_secs_f64() * 1000.);
                    assert_eq!(editor.policy_baseline, editor.document);
                }
                let commit_started = Instant::now();
                editor.flush_history();
                let history_commit_ms = commit_started.elapsed().as_secs_f64() * 1000.;
                elapsed.sort_by(f64::total_cmp);
                println!(
                    "FIRST_HISTORY_MOTION {}",
                    serde_json::json!({"payload":payload,"nodes":count,"frames":20,"engine_authoring":true,"history_commit_ms":history_commit_ms,"actual_json_formats":editor.json_formats,"snapshots":editor.history.entries().len(),"notifications":editor.document_revision-revision,"p95_ms":elapsed[18],"max_ms":elapsed[19],"serialized_document_bytes":serde_json::to_vec(&editor.document).unwrap().len()})
                );
                assert_eq!(editor.history.entries().len(), 2);
                let after = editor.document.clone();
                assert_eq!(editor.history.undo().unwrap(), before);
                assert_eq!(editor.history.redo().unwrap(), after);
            }
        }
    }

    #[cfg(windows)]
    fn first_history_working_set() -> usize {
        #[repr(C)]
        struct Counters {
            cb: u32,
            faults: u32,
            values: [usize; 8],
        }
        #[link(name = "kernel32")]
        unsafe extern "system" {
            fn GetCurrentProcess() -> *mut std::ffi::c_void;
        }
        #[link(name = "psapi")]
        unsafe extern "system" {
            fn GetProcessMemoryInfo(
                handle: *mut std::ffi::c_void,
                counters: *mut Counters,
                size: u32,
            ) -> i32;
        }
        let mut counters = Counters {
            cb: std::mem::size_of::<Counters>() as u32,
            faults: 0,
            values: [0; 8],
        };
        // The pseudohandle remains owned by the OS; the buffer covers the declared C layout.
        assert_ne!(
            unsafe {
                GetProcessMemoryInfo(
                    GetCurrentProcess(),
                    &mut counters,
                    std::mem::size_of::<Counters>() as u32,
                )
            },
            0
        );
        counters.values[1]
    }

    #[test]
    fn first_history_eviction_releases_file_documents_and_reports_working_set() {
        let (_fixture, mut editor, id, _) = preservation_asset_fixture(
            serde_json::json!({"payload":"x".repeat(1_048_576)}),
            b"exact",
        );
        editor.history = module_engine_project::SnapshotHistory::new(editor.document.clone(), 1);
        let ctx = egui::Context::default();
        editor.request_asset_action(
            BrowserAction::Rename {
                id,
                name: "renamed.bin".into(),
            },
            &ctx,
        );
        complete_asset_job(&mut editor, &ctx);
        let retained_before: usize = editor
            .workflow
            .asset_history
            .values()
            .map(|record| {
                serde_json::to_vec(&record.before).unwrap().len()
                    + serde_json::to_vec(&record.after).unwrap().len()
            })
            .sum();
        #[cfg(windows)]
        let working_set_before = first_history_working_set();
        for index in 0..3 {
            editor.document.name = format!("ordinary edit {index}");
            editor.changed(false);
            editor.flush_history();
        }
        assert!(editor.workflow.asset_history.is_empty());
        assert_eq!(editor.history.entries().len(), 2);
        #[cfg(not(windows))]
        println!("FIRST_HISTORY_MEMORY serialized_file_documents_before={retained_before} after=0");
        #[cfg(windows)]
        println!(
            "FIRST_HISTORY_MEMORY {}",
            serde_json::json!({"file_document_serialized_bytes_before":retained_before,"file_document_serialized_bytes_after":0,"process_working_set_before":working_set_before,"process_working_set_after":first_history_working_set(),"note":"working set includes allocator and unrelated Editor state; serialized bytes are not heap bytes"})
        );
    }

    #[test]
    fn first_history_material_and_large_file_journal_cost() {
        let (fixture, mut editor) = Fixture::new(false);
        let ctx = egui::Context::default();
        editor.request_asset_action(
            BrowserAction::NewMaterial {
                path: "assets/cost.material".into(),
            },
            &ctx,
        );
        complete_asset_job(&mut editor, &ctx);
        let manifest = AssetManifest::from_value(&editor.document.asset_manifest).unwrap();
        let id = manifest
            .assets
            .iter()
            .find(|(_, a)| a.path == "assets/cost.material")
            .unwrap()
            .0
            .clone();
        let mut elapsed = Vec::new();
        for i in 0..200 {
            let document = editor.document.clone();
            editor
                .assets
                .test_material_details(&fixture.root)
                .test_edit(&document, &id, if i % 2 == 0 { 0.21 } else { 0.79 });
            let action = editor
                .assets
                .test_material_details(&fixture.root)
                .test_apply(&id);
            let began = Instant::now();
            editor.request_asset_action(action, &ctx);
            complete_asset_job(&mut editor, &ctx);
            elapsed.push(began.elapsed().as_secs_f64() * 1000.);
        }
        let exact = fs::read(fixture.root.join("assets/cost.material")).unwrap();
        let began = Instant::now();
        editor.undo();
        let undo_ms = began.elapsed().as_secs_f64() * 1000.;
        editor.redo();
        assert_eq!(
            fs::read(fixture.root.join("assets/cost.material")).unwrap(),
            exact
        );
        fs::write(
            fixture.root.join("assets/large.bin"),
            vec![173u8; 16 * 1024 * 1024],
        )
        .unwrap();
        let infos = AssetWorkspace::new(&fixture.root, Vec::<String>::new())
            .unwrap()
            .synchronize(&mut editor.document)
            .unwrap();
        let large = infos
            .iter()
            .find(|a| a.path == "assets/large.bin")
            .unwrap()
            .id
            .clone();
        editor.changed(false);
        assert!(editor.save_workflow());
        let began = Instant::now();
        editor.request_asset_action(
            BrowserAction::Rename {
                id: large,
                name: "large-moved.bin".into(),
            },
            &ctx,
        );
        complete_asset_job(&mut editor, &ctx);
        let move_ms = began.elapsed().as_secs_f64() * 1000.;
        let began = Instant::now();
        editor.undo();
        let file_undo_ms = began.elapsed().as_secs_f64() * 1000.;
        assert_eq!(
            fs::read(fixture.root.join("assets/large.bin")).unwrap(),
            vec![173u8; 16 * 1024 * 1024]
        );
        editor.redo();
        assert_eq!(
            fs::read(fixture.root.join("assets/large-moved.bin")).unwrap(),
            vec![173u8; 16 * 1024 * 1024]
        );
        fn disk(path: &Path) -> u64 {
            fs::read_dir(path)
                .unwrap()
                .map(|entry| {
                    let p = entry.unwrap().path();
                    if p.is_dir() {
                        disk(&p)
                    } else {
                        fs::metadata(p).unwrap().len()
                    }
                })
                .sum()
        }
        elapsed.sort_by(f64::total_cmp);
        println!(
            "FIRST_HISTORY_FILE_COST {}",
            serde_json::json!({"material_applies":200,"apply_p95_ms":elapsed[189],"apply_max_ms":elapsed[199],"material_undo_ms":undo_ms,"resource_bytes":16*1024*1024,"rename_ms":move_ms,"file_undo_ms":file_undo_ms,"retained_snapshots":editor.history.entries().len(),"file_records":editor.workflow.asset_history.len(),"journal_disk_bytes":disk(&fixture.root.join(".asset-history"))})
        );
    }

    #[test]
    fn first_history_scene_history_memory_scaling() {
        for scene_count in [1, 10, 100] {
            let (_fixture, mut editor) = Fixture::new(true);
            let mut template = editor
                .document
                .game
                .as_ref()
                .unwrap()
                .scenes
                .values()
                .next()
                .unwrap()
                .clone();
            template.objects.truncate(1);
            editor.document.game.as_mut().unwrap().scenes = (0..scene_count)
                .map(|i| (format!("scene-{i}"), template.clone()))
                .collect();
            editor.history =
                module_engine_project::SnapshotHistory::new(editor.document.clone(), 200);
            for transition in 1..=201 {
                editor
                    .document
                    .game
                    .as_mut()
                    .unwrap()
                    .scenes
                    .get_mut("scene-0")
                    .unwrap()
                    .objects[0]
                    .object
                    .transform
                    .translation[0] = transition as f32;
                editor.changed(false);
                editor.flush_history();
                if [1, 10, 100, 200, 201].contains(&transition) {
                    let serialized: usize = editor
                        .history
                        .entries()
                        .iter()
                        .map(|entry| serde_json::to_vec(&entry.document).unwrap().len())
                        .sum();
                    #[cfg(windows)]
                    let working_set = first_history_working_set();
                    #[cfg(not(windows))]
                    let working_set = 0;
                    println!(
                        "FIRST_HISTORY_SCENE_MEMORY {}",
                        serde_json::json!({"scenes":scene_count,"transition":transition,"retained_snapshots":editor.history.entries().len(),"serialized_history_bytes":serialized,"process_working_set":working_set,"scope":"serialized volume is distinct from heap allocation, process working set includes caches and allocator"})
                    );
                }
            }
            assert_eq!(editor.history.entries().len(), 201);
            assert_eq!(editor.history.cursor(), 200);
        }
    }

    #[test]
    fn first_history_raw_group_gesture_release_and_json_visibility() {
        for payload in [8_192, 262_144] {
            for count in [1, 20, 100] {
                for visible in [false, true] {
                    let (_fixture, mut editor) = Fixture::new(false);
                    assert!(editor.can_author_engine());
                    editor
                        .document
                        .legacy_archive
                        .insert("weight".into(), serde_json::json!("x".repeat(payload)));
                    let prototype = editor.document.root.nodes[0].clone();
                    editor.document.root.edges.clear();
                    editor.document.root.nodes = (0..count)
                        .map(|i| {
                            let mut n = prototype.clone();
                            n.id = format!("gesture-{i}");
                            n.position = [60., 60. + i as f32 * 160.];
                            n
                        })
                        .collect();
                    editor.history =
                        module_engine_project::SnapshotHistory::new(editor.document.clone(), 200);
                    let before = editor.document.clone();
                    let ctx = egui::Context::default();
                    let frame = |editor: &mut Editor, events| {
                        let formats_before = editor.json_formats;
                        ctx.run_ui(
                            egui::RawInput {
                                screen_rect: Some(egui::Rect::from_min_size(
                                    egui::Pos2::ZERO,
                                    egui::vec2(1200., 720.),
                                )),
                                events,
                                ..Default::default()
                            },
                            |ui| {
                                editor.finish_released_graph_drag(
                                    ui.input(|input| input.pointer.primary_down()),
                                );
                                editor.authoring_intent = true;
                                editor.graph_panel(ui);
                                editor.authoring_intent = false;
                            },
                        )
                        .drop_without_applying_deltas();
                        if visible {
                            editor.refresh_json_draft();
                        }
                        assert!(
                            editor.json_formats - formats_before <= 1,
                            "more than one format per UI frame"
                        );
                    };
                    frame(&mut editor, vec![]);
                    editor.graph_canvas.selected_nodes = editor
                        .document
                        .root
                        .nodes
                        .iter()
                        .map(|n| n.id.clone())
                        .collect();
                    let start = editor.graph_canvas.layout.headers["gesture-0"].center();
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
                    let formats = editor.json_formats;
                    let mut times = Vec::new();
                    for i in 1..=20 {
                        let began = Instant::now();
                        frame(
                            &mut editor,
                            vec![egui::Event::PointerMoved(
                                start + egui::vec2(i as f32 * 2., i as f32),
                            )],
                        );
                        times.push(began.elapsed().as_secs_f64() * 1000.);
                        if i == 10 {
                            editor.last_tick += 1.;
                            frame(&mut editor, vec![]);
                            editor.poll_candidates();
                            assert_eq!(
                                editor.history.entries().len(),
                                1,
                                "held stationary drag must not debounce into an Undo boundary"
                            );
                        }
                    }
                    let release_started = Instant::now();
                    frame(
                        &mut editor,
                        vec![egui::Event::PointerButton {
                            pos: start + egui::vec2(40., 20.),
                            button: egui::PointerButton::Primary,
                            pressed: false,
                            modifiers: Default::default(),
                        }],
                    );
                    let release_ms = release_started.elapsed().as_secs_f64() * 1000.;
                    if visible {
                        assert_eq!(
                            serde_json::from_str::<GraphDocument>(&editor.json_draft).unwrap(),
                            editor.document
                        );
                    }
                    let gesture_formats = editor.json_formats - formats;
                    assert_eq!(editor.policy_baseline, editor.document);
                    let snapshots = editor.history.entries().len();
                    let after = editor.document.clone();
                    assert_ne!(after, before);
                    assert!(
                        after
                            .root
                            .nodes
                            .iter()
                            .zip(&before.root.nodes)
                            .all(|(a, b)| a.position != b.position)
                    );
                    assert_eq!(editor.history.entries().len(), 2);
                    if count == 1 && !visible {
                        let drag = |editor: &mut Editor, back: bool| {
                            frame(editor, vec![]);
                            let start = editor.graph_canvas.layout.headers["gesture-0"].center();
                            frame(editor, vec![egui::Event::PointerMoved(start)]);
                            frame(
                                editor,
                                vec![egui::Event::PointerButton {
                                    pos: start,
                                    button: egui::PointerButton::Primary,
                                    pressed: true,
                                    modifiers: Default::default(),
                                }],
                            );
                            frame(
                                editor,
                                vec![egui::Event::PointerMoved(start + egui::vec2(30., 0.))],
                            );
                            if back {
                                frame(editor, vec![egui::Event::PointerMoved(start)]);
                            }
                            frame(
                                editor,
                                vec![egui::Event::PointerButton {
                                    pos: if back {
                                        start
                                    } else {
                                        start + egui::vec2(30., 0.)
                                    },
                                    button: egui::PointerButton::Primary,
                                    pressed: false,
                                    modifiers: Default::default(),
                                }],
                            );
                        };
                        drag(&mut editor, false);
                        let second = editor.document.clone();
                        assert_ne!(second, after);
                        assert_eq!(
                            editor.history.entries().len(),
                            3,
                            "two quick releases must be distinct Undo transitions"
                        );
                        editor.undo();
                        assert_eq!(editor.document, after);
                        editor.undo();
                        assert_eq!(editor.document, before);
                        editor.redo();
                        assert_eq!(editor.document, after);
                        editor.redo();
                        assert_eq!(editor.document, second);
                        drag(&mut editor, true);
                        assert_eq!(
                            editor.document, second,
                            "out-and-back changes no authored positions"
                        );
                        assert_eq!(editor.history.entries().len(), 3);
                        editor.undo();
                        assert_eq!(editor.document, after);
                    }
                    // An unfinished out-and-back edit is equal to the accepted boundary.
                    editor.engine_actions(
                        after
                            .root
                            .nodes
                            .iter()
                            .map(|n| {
                                crate::canvas::CanvasAction::Move(
                                    n.id.clone(),
                                    [n.position[0] + 10., n.position[1]],
                                )
                            })
                            .collect(),
                    );
                    editor.engine_actions(
                        after
                            .root
                            .nodes
                            .iter()
                            .map(|n| crate::canvas::CanvasAction::Move(n.id.clone(), n.position))
                            .collect(),
                    );
                    editor.undo();
                    assert_eq!(editor.document, before);
                    editor.redo();
                    assert_eq!(editor.document, after);
                    times.sort_by(f64::total_cmp);
                    println!(
                        "FIRST_HISTORY_RAW_GESTURE {}",
                        serde_json::json!({"nodes":count,"payload":payload,"engine_authoring":true,"json_visible":visible,"actual_json_formats":gesture_formats,"release_ms":release_ms,"snapshots":snapshots,"p95_ms":times[18],"max_ms":times[19],"scope":"egui raw pointer gesture, not native input latency"})
                    );
                }
            }
        }
    }

    #[test]
    fn first_history_group_batch_preserves_noops_order_and_pending_json() {
        use crate::canvas::CanvasAction;
        let (_fixture, mut editor) = Fixture::new(false);
        let ids: Vec<_> = editor
            .document
            .root
            .nodes
            .iter()
            .take(3)
            .map(|node| node.id.clone())
            .collect();
        let revision = editor.document_revision;
        let old_json = editor.json_draft.clone();
        let actions = ids
            .iter()
            .enumerate()
            .map(|(i, id)| CanvasAction::Move(id.clone(), [100. + i as f32, 250.]))
            .collect();
        editor.engine_actions(actions);
        assert_eq!(editor.document_revision, revision + 1);
        assert_eq!(
            editor.json_draft, old_json,
            "hidden JSON must not be formatted per move"
        );
        editor.refresh_json_draft();
        assert_eq!(
            serde_json::from_str::<GraphDocument>(&editor.json_draft).unwrap(),
            editor.document
        );
        let revision = editor.document_revision;
        editor.engine_actions(
            ids.iter()
                .enumerate()
                .map(|(i, id)| CanvasAction::Move(id.clone(), [100. + i as f32, 250.]))
                .collect(),
        );
        assert_eq!(
            editor.document_revision, revision,
            "no-op positions must not dirty the document"
        );
        editor.json_draft = "{ unfinished author input".into();
        editor.json_dirty = true;
        let document = editor.document.clone();
        editor.engine_actions(vec![CanvasAction::Move(ids[0].clone(), [999., 999.])]);
        editor.refresh_json_draft();
        assert_eq!(editor.document, document);
        assert_eq!(editor.json_draft, "{ unfinished author input");
        assert!(!editor.apply_json());
        assert_eq!(editor.json_draft, "{ unfinished author input");
        assert_eq!(editor.document, document);
        let mut authored = document.clone();
        authored.name = "Explicit manual JSON edit".into();
        editor.json_draft = serde_json::to_string_pretty(&authored).unwrap();
        editor.json_dirty = true;
        editor.refresh_json_draft();
        assert!(editor.apply_json(), "{}", editor.status);
        assert_eq!(editor.document, authored);
    }

    #[test]
    fn first_history_file_boundary_never_replays_without_cursor_transition() {
        let (fixture, mut editor, id, _) = preservation_asset_fixture(
            serde_json::json!({"unknown": [null, {"x": 7}]}),
            b"exact\0author\xffbytes",
        );
        editor.history = module_engine_project::SnapshotHistory::new(editor.document.clone(), 1);
        let ctx = egui::Context::default();
        for name in ["one.bin", "two.bin"] {
            editor.request_asset_action(
                BrowserAction::Rename {
                    id: id.clone(),
                    name: name.into(),
                },
                &ctx,
            );
            complete_asset_job(&mut editor, &ctx);
        }
        editor.undo();
        assert_eq!(editor.history.cursor(), 0);
        let document = editor.document.clone();
        let files = fixture_files(&fixture.root);
        let revision = editor.document_revision;
        editor.changed(false);
        editor.undo();
        assert_eq!(editor.document, document);
        assert_eq!(fixture_files(&fixture.root), files);
        assert_eq!(editor.document_revision, revision + 1);
        assert!(editor.history.can_redo());
        editor.redo();
        assert_eq!(
            fs::read(fixture.root.join("assets/two.bin")).unwrap(),
            b"exact\0author\xffbytes"
        );
        editor.undo();
        assert_eq!(editor.document, document);
        let restored = fixture_files(&fixture.root);
        let authored = |items: &BTreeMap<PathBuf, String>| {
            items
                .iter()
                .filter(|(path, _)| !path.starts_with(".asset-history"))
                .map(|(path, hash)| (path.clone(), hash.clone()))
                .collect::<BTreeMap<_, _>>()
        };
        assert_eq!(authored(&restored), authored(&files));
        for (path, hash) in &files {
            assert_eq!(
                restored.get(path),
                Some(hash),
                "pre-existing authored or recovery bytes changed: {path:?}"
            );
        }
        for path in restored.keys().filter(|path| !files.contains_key(*path)) {
            assert!(
                path.starts_with(".asset-history"),
                "unexpected replay file: {path:?}"
            );
            let relative = path.strip_prefix(".asset-history").unwrap();
            let parts: Vec<_> = relative.components().collect();
            assert!(parts.len() >= 2);
            if parts.len() == 2 {
                assert_eq!(parts[1].as_os_str(), "record.json");
                let record: serde_json::Value =
                    serde_json::from_slice(&fs::read(fixture.root.join(path)).unwrap()).unwrap();
                assert_eq!(record["id"].as_str(), parts[0].as_os_str().to_str());
            } else {
                assert_eq!(parts.len(), 3);
                assert!(parts[1].as_os_str() == "before" || parts[1].as_os_str() == "after");
                assert_eq!(path.extension().unwrap(), "bin");
            }
        }
    }

    #[test]
    fn first_history_prunes_file_documents_on_plain_branch_and_eviction() {
        let (fixture, mut editor, id, _) =
            preservation_asset_fixture(serde_json::json!({"opaque":null}), b"bytes");
        editor.history = module_engine_project::SnapshotHistory::new(editor.document.clone(), 1);
        let ctx = egui::Context::default();
        editor.request_asset_action(
            BrowserAction::Rename {
                id,
                name: "renamed.bin".into(),
            },
            &ctx,
        );
        complete_asset_job(&mut editor, &ctx);
        assert_eq!(editor.workflow.asset_history.len(), 1);
        editor.undo();
        edit_name(&mut editor);
        editor.flush_history();
        assert!(
            editor.workflow.asset_history.is_empty(),
            "plain branch retained unreachable documents"
        );
        assert_eq!(
            fs::read(fixture.root.join("assets/original.bin")).unwrap(),
            b"bytes"
        );
    }

    #[test]
    fn preservation_save_as_matrix_keeps_source_and_opaque_drafts_on_cancel_conflict_and_copy() {
        for (key, value, bytes) in preservation_cases() {
            for mode in ["cancel", "conflict", "copy"] {
                let label = format!("key={key:?}, mode={mode}");
                let (fixture, mut editor) = Fixture::new(true);
                let ctx = egui::Context::default();
                let archive = preservation_archive(key, value.clone());
                editor
                    .document
                    .legacy_archive
                    .insert("foreign.namespace".into(), archive.clone());
                editor
                    .document
                    .properties
                    .inactive
                    .global
                    .insert("foreign.namespace".into(), archive);
                let mut candidate = stage_save_as_json_draft(&fixture, &mut editor);
                fs::write(fixture.root.join("assets/preservation.bin"), &bytes).unwrap();
                let mut manifest = AssetManifest::from_value(&candidate.asset_manifest).unwrap();
                manifest
                    .register(
                        "preservation-stable-id",
                        "assets/preservation.bin",
                        &fixture.root,
                    )
                    .unwrap();
                candidate.asset_manifest = serde_json::to_value(manifest).unwrap();
                editor.json_draft = serde_json::to_string_pretty(&candidate).unwrap();
                let destination = fixture.root.join("copy-😀").join("project.json");
                if mode == "conflict" {
                    fs::create_dir_all(destination.parent().unwrap().join("assets")).unwrap();
                    fs::write(
                        destination
                            .parent()
                            .unwrap()
                            .join("assets/save-as-note.txt"),
                        b"existing destination resource",
                    )
                    .unwrap();
                    fs::write(destination.parent().unwrap().join("keep.bin"), [8, 0, 255]).unwrap();
                }
                let before = file_command_state(&editor);
                let files = fixture_files(&fixture.root);
                let recent_path = editor.workflow.recent_path.clone().unwrap();
                assert!(
                    !recent_path.starts_with(&fixture.root),
                    "Recent must remain in isolated personal settings"
                );
                let recent = fs::read(&recent_path).unwrap();
                editor.workflow.picker_result =
                    Some(Ok((mode != "cancel").then_some(destination.clone())));
                editor.dispatch_command(Command::SaveAs, &ctx);
                assert_file_command_state(&editor, &before, &format!("{label}: dispatch"));
                drain_file_job(&mut editor, &ctx);
                for (relative, hash) in &files {
                    assert_eq!(
                        module_engine_project::hash_file(&fixture.root.join(relative)).unwrap(),
                        *hash,
                        "{label}: source/target changed: {}",
                        relative.display()
                    );
                }
                if mode == "copy" {
                    assert!(
                        !editor.workflow.show_report,
                        "{label}: {}",
                        editor.workflow.report
                    );
                    assert_copy_candidate(&project::read(&destination).unwrap(), &candidate);
                    assert_copy_candidate(&editor.document, &candidate);
                    assert!(
                        editor.workflow.saved == editor.document,
                        "Saved boundary differs"
                    );
                    assert_eq!(Path::new(&editor.path), destination.canonicalize().unwrap());
                    assert_eq!(
                        editor.workflow.recent.paths[0],
                        destination.canonicalize().unwrap()
                    );
                    assert_eq!(
                        fs::read(crate::distribution::project_binding_path(&destination).unwrap())
                            .unwrap(),
                        fs::read(crate::distribution::project_binding_path(&fixture.path).unwrap())
                            .unwrap(),
                        "{label}: copied Engine binding"
                    );
                    assert_eq!(
                        fs::read(
                            destination
                                .parent()
                                .unwrap()
                                .join("assets/preservation.bin")
                        )
                        .unwrap(),
                        bytes,
                        "{label}"
                    );
                    let copied =
                        AssetManifest::from_value(&editor.document.asset_manifest).unwrap();
                    assert_eq!(
                        copied.assets["preservation-stable-id"].path,
                        "assets/preservation.bin"
                    );
                    copied.verify(destination.parent().unwrap()).unwrap();
                    assert!(!editor.json_dirty && !editor.has_unsaved_work());
                } else {
                    assert_file_command_state(&editor, &before, &format!("{label}: completion"));
                    assert_eq!(
                        fixture_files(&fixture.root),
                        files,
                        "{label}: unaccounted files"
                    );
                    assert_eq!(
                        fs::read(&recent_path).unwrap(),
                        recent,
                        "{label}: Recent changed"
                    );
                    assert_eq!(editor.workflow.show_report, mode == "conflict", "{label}");
                    assert!(!destination.exists(), "{label}: candidate published");
                }
            }
        }
    }

    #[test]
    fn preservation_asset_replay_failed_json_publish_rolls_back_undo_and_redo() {
        for operation in ["rename", "delete"] {
            for forward in [false, true] {
                let label = format!("{operation}, forward={forward}");
                let archive =
                    preservation_archive("literal.key", serde_json::json!([null, {"0": false}]));
                let bytes = [0, 255, 1, 0];
                let (fixture, mut editor, id, _) = preservation_asset_fixture(archive, &bytes);
                let ctx = egui::Context::default();
                let original = editor.document.clone();
                let action = if operation == "rename" {
                    BrowserAction::Rename {
                        id,
                        name: "renamed.bin".into(),
                    }
                } else {
                    BrowserAction::Delete {
                        id,
                        replacement: None,
                        detach: false,
                    }
                };
                editor.request_asset_action(action, &ctx);
                complete_asset_job(&mut editor, &ctx);
                let accepted = editor.document.clone();
                if forward {
                    editor.undo();
                    assert_eq!(editor.document, original, "{label}: setup Undo");
                }
                let expected = if forward { &accepted } else { &original };
                let valid_path_state = file_command_state(&editor);
                let blocked = fixture.root.join("blocked-project.json");
                fs::create_dir(&blocked).unwrap();
                editor.path = blocked.to_string_lossy().into_owned();
                let before = file_command_state(&editor);
                let files = fixture_files(&fixture.root);
                let recent_path = editor.workflow.recent_path.clone().unwrap();
                let recent = fs::read(&recent_path).unwrap();
                if forward {
                    editor.redo();
                } else {
                    editor.undo();
                }
                assert!(
                    editor
                        .status
                        .starts_with("File Undo/Redo did not complete:"),
                    "{label}: {}",
                    editor.status
                );
                assert_file_command_state(&editor, &before, &label);
                let mut remaining = fixture_files(&fixture.root);
                for (relative, hash) in &files {
                    assert_eq!(
                        remaining.remove(relative).as_ref(),
                        Some(hash),
                        "{label}: failed replay changed {}",
                        relative.display()
                    );
                }
                assert!(
                    remaining.is_empty(),
                    "{label}: rejected project path must not stage files: {remaining:?}"
                );
                assert_eq!(
                    fs::read(&recent_path).unwrap(),
                    recent,
                    "{label}: Recent changed"
                );
                editor.path = fixture.path.to_string_lossy().into_owned();
                assert_file_command_state(
                    &editor,
                    &valid_path_state,
                    &format!("{label}: path restored"),
                );
                if forward {
                    editor.redo();
                } else {
                    editor.undo();
                }
                assert_eq!(
                    editor.document, *expected,
                    "{label}: retry must remain usable"
                );
                assert_eq!(
                    project::read(&fixture.path).unwrap(),
                    *expected,
                    "{label}: retry persistence"
                );
                if !forward {
                    assert_eq!(
                        fs::read(fixture.root.join("assets/original.bin")).unwrap(),
                        bytes,
                        "{label}: restored bytes"
                    );
                }
            }
        }
    }

    #[test]
    fn preservation_asset_branch_keeps_ids_bytes_and_opaque_payload_after_move_delete_undo_redo() {
        for (key, value, bytes) in preservation_cases() {
            let archive = preservation_archive(key, value);
            let (fixture, mut editor, id, untouched) =
                preservation_asset_fixture(archive.clone(), &bytes);
            let ctx = egui::Context::default();
            let original = editor.document.clone();
            let binding_path = crate::distribution::project_binding_path(&fixture.path).unwrap();
            let binding = fs::read(&binding_path).unwrap();
            editor.request_asset_action(
                BrowserAction::Rename {
                    id: id.clone(),
                    name: "renamed.bin".into(),
                },
                &ctx,
            );
            complete_asset_job(&mut editor, &ctx);
            let rename_id = editor.history.current_id();
            assert_eq!(
                AssetManifest::from_value(&editor.document.asset_manifest)
                    .unwrap()
                    .assets[&id]
                    .path,
                "assets/renamed.bin"
            );
            assert_eq!(
                fs::read(fixture.root.join("assets/renamed.bin")).unwrap(),
                bytes
            );
            editor.undo();
            assert_eq!(editor.document, original, "{key:?}: rename Undo");
            assert!(editor.history.can_redo());
            editor.request_asset_action(
                BrowserAction::Delete {
                    id: id.clone(),
                    replacement: None,
                    detach: false,
                },
                &ctx,
            );
            complete_asset_job(&mut editor, &ctx);
            let deleted = editor.document.clone();
            let delete_id = editor.history.current_id();
            assert!(delete_id > rename_id, "history identity must not be reused");
            assert!(!editor.history.can_redo());
            assert!(
                !editor.workflow.asset_history.contains_key(&rename_id),
                "discarded branch retained a filesystem record"
            );
            let deleted_manifest = AssetManifest::from_value(&deleted.asset_manifest).unwrap();
            assert!(!deleted_manifest.assets.contains_key(&id));
            assert_eq!(
                deleted_manifest.assets[&untouched].path,
                "assets/untouched.bin"
            );
            let before_unavailable_redo = file_command_state(&editor);
            let files = fixture_files(&fixture.root);
            editor.redo();
            assert_file_command_state(&editor, &before_unavailable_redo, "discarded branch Redo");
            assert_eq!(fixture_files(&fixture.root), files);
            for (forward, expected) in [(false, &original), (true, &deleted), (false, &original)] {
                if forward {
                    editor.redo();
                } else {
                    editor.undo();
                }
                assert_eq!(editor.document, *expected, "{key:?}: forward={forward}");
                assert_eq!(
                    project::read(&fixture.path).unwrap(),
                    *expected,
                    "{key:?}: persisted boundary"
                );
                assert_eq!(
                    editor.document.legacy_archive["foreign.namespace"], archive,
                    "{key:?}: exact archive"
                );
                assert_eq!(
                    editor.document.properties.inactive.global["foreign.namespace"], archive,
                    "{key:?}: inactive payload"
                );
                assert_eq!(
                    fs::read(fixture.root.join("assets/untouched.bin")).unwrap(),
                    b"unrelated author bytes"
                );
                assert!(
                    !fixture.root.join("assets/renamed.bin").exists(),
                    "discarded branch was replayed"
                );
                if !forward {
                    assert_eq!(
                        fs::read(fixture.root.join("assets/original.bin")).unwrap(),
                        bytes
                    );
                    assert_eq!(
                        AssetManifest::from_value(&editor.document.asset_manifest)
                            .unwrap()
                            .assets[&id]
                            .path,
                        "assets/original.bin"
                    );
                } else {
                    assert!(!fixture.root.join("assets/original.bin").exists());
                }
                assert_eq!(fs::read(&binding_path).unwrap(), binding);
            }
        }
    }

    fn key(key: Key, modifiers: Modifiers) -> Event {
        Event::Key {
            key,
            physical_key: Some(key),
            pressed: true,
            repeat: false,
            modifiers,
        }
    }

    fn keyboard_frame(
        ctx: &egui::Context,
        editor: &mut Editor,
        text: &mut String,
        text_focus: bool,
        time: f64,
        mut events: Vec<Event>,
    ) {
        let modifiers = events
            .iter()
            .find_map(|event| {
                if let Event::Key { modifiers, .. } = event {
                    Some(*modifiers)
                } else {
                    None
                }
            })
            .unwrap_or_default();
        events.insert(0, Event::ModifiersChanged(modifiers));
        let output = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(900., 650.))),
                time: Some(time),
                focused: true,
                events,
                ..Default::default()
            },
            |ui| {
                // Match the real editor order: shortcuts run before pane widgets.
                editor.workflow_frame(ui.ctx());
                let edit = ui.add(egui::TextEdit::singleline(text).id(Id::new("workflow-text")));
                let viewport = ui.interact(
                    Rect::from_min_max(Pos2::new(0., 50.), Pos2::new(900., 650.)),
                    Id::new("workflow-viewport"),
                    Sense::click(),
                );
                if text_focus {
                    edit.request_focus();
                } else {
                    viewport.request_focus();
                }
            },
        );
        output.drop_without_applying_deltas();
    }

    #[test]
    fn unsaved_project_guard_cancel_preserves_work_and_no_save_quit_keeps_document() {
        let (_fixture, mut editor) = Fixture::new(false);
        let ctx = egui::Context::default();
        edit_name(&mut editor);
        let working = editor.document.clone();
        editor.dispatch_command(Command::Quit, &ctx);
        assert!(matches!(editor.workflow.guard, Some(Action::Quit)));
        assert!(!editor.workflow.allow_close);
        editor.resolve_guard(2, &ctx);
        assert!(editor.workflow.guard.is_none());
        assert_eq!(editor.document, working);
        assert!(editor.has_unsaved_work());
        editor.dispatch_command(Command::Quit, &ctx);
        editor.resolve_guard(1, &ctx);
        assert!(editor.workflow.allow_close);
        assert_eq!(editor.document, working);
        assert!(editor.has_unsaved_work());
    }

    #[test]
    fn invalid_json_cannot_save_and_continue_or_silently_replace_working_model() {
        let (fixture, mut editor) = Fixture::new(false);
        let ctx = egui::Context::default();
        let model = editor.document.clone();
        let on_disk = fs::read(&fixture.path).unwrap();
        editor.json_draft = "{ unfinished JSON".into();
        editor.json_dirty = true;
        editor.dispatch_command(Command::Quit, &ctx);
        assert!(matches!(editor.workflow.guard, Some(Action::Quit)));
        editor.resolve_guard(0, &ctx);
        assert!(matches!(editor.workflow.guard, Some(Action::Quit)));
        assert!(!editor.workflow.allow_close);
        assert_eq!(editor.document, model);
        assert_eq!(editor.json_draft, "{ unfinished JSON");
        assert!(editor.json_dirty);
        assert_eq!(fs::read(&fixture.path).unwrap(), on_disk);
    }

    #[test]
    fn failed_save_does_not_advance_guard_or_clear_dirty_state() {
        let (fixture, mut editor) = Fixture::new(false);
        let ctx = egui::Context::default();
        edit_name(&mut editor);
        let working = editor.document.clone();
        let saved = editor.workflow.saved.clone();
        let blocked_target = fixture.root.join("folder-instead-of-project.json");
        fs::create_dir(&blocked_target).unwrap();
        editor.path = blocked_target.to_string_lossy().into_owned();
        editor.dispatch_command(Command::Quit, &ctx);
        editor.resolve_guard(0, &ctx);
        assert!(matches!(editor.workflow.guard, Some(Action::Quit)));
        assert!(!editor.workflow.allow_close);
        assert!(editor.dirty);
        assert!(editor.has_unsaved_work());
        assert_eq!(editor.document, working);
        assert_eq!(editor.workflow.saved, saved);
        assert_eq!(crate::project::read(&fixture.path).unwrap(), saved);
    }

    #[test]
    fn save_as_cancel_picker_error_and_publish_failure_preserve_dirty_json_and_play() {
        for mode in ["cancel", "picker-error", "copy-error", "same-path-error"] {
            let (fixture, mut editor) = Fixture::new(true);
            let ctx = egui::Context::default();
            stage_save_as_json_draft(&fixture, &mut editor);
            let result = match mode {
                "cancel" => Ok(None),
                "picker-error" => Err("Injected picker configuration error".into()),
                _ => {
                    let blocked = fixture.root.join(format!("{mode}.json"));
                    fs::create_dir(&blocked).unwrap();
                    if mode == "same-path-error" {
                        // A directory at the current JSON destination supplies
                        // a deterministic write error on both Windows/Linux.
                        editor.path = blocked.to_string_lossy().into_owned();
                    }
                    Ok(Some(blocked))
                }
            };
            let state = file_command_state(&editor);
            let files = fixture_files(&fixture.root);
            let recent = fs::read(editor.workflow.recent_path.as_ref().unwrap()).unwrap();
            editor.workflow.picker_result = Some(result);
            editor.dispatch_command(Command::SaveAs, &ctx);
            assert_file_command_state(&editor, &state, &format!("{mode}: dispatch"));
            drain_file_job(&mut editor, &ctx);
            assert_file_command_state(&editor, &state, &format!("{mode}: completion"));
            let mut remaining = fixture_files(&fixture.root);
            for (relative, original) in &files {
                assert_eq!(
                    remaining.remove(relative).as_ref(),
                    Some(original),
                    "{mode}: original changed: {}",
                    relative.display()
                );
            }
            assert!(
                remaining.is_empty(),
                "{mode}: known invalid targets must reject before staging: {remaining:?}"
            );
            assert_eq!(
                fs::read(editor.workflow.recent_path.as_ref().unwrap()).unwrap(),
                recent
            );
            assert!(editor.workflow.job.is_none());
            assert_eq!(editor.workflow.show_report, mode != "cancel");
            assert!(matches!(
                editor.workflow.picker_requests.as_slice(),
                [(DialogPurpose::SaveAs, _)]
            ));
        }
    }

    #[test]
    fn save_as_same_path_applies_json_only_after_save_and_preserves_history() {
        let (fixture, mut editor) = Fixture::new(true);
        let ctx = egui::Context::default();
        let candidate = stage_save_as_json_draft(&fixture, &mut editor);
        let state = file_command_state(&editor);
        let history = history_state(&editor);
        let source_binding = crate::distribution::project_binding_path(&fixture.path).unwrap();
        let binding = fs::read(&source_binding).unwrap();
        editor.workflow.picker_result = Some(Ok(Some(fixture.path.clone())));
        editor.dispatch_command(Command::SaveAs, &ctx);
        assert_file_command_state(&editor, &state, "same-path dispatch");
        drain_file_job(&mut editor, &ctx);
        assert!(!editor.workflow.show_report, "{}", editor.workflow.report);
        assert!(
            project::read(&fixture.path).unwrap() == candidate,
            "saved candidate differs"
        );
        assert!(editor.document == candidate, "adopted candidate differs");
        assert!(editor.workflow.saved == candidate, "saved boundary differs");
        assert!(!editor.json_dirty && !editor.dirty);
        assert!(!editor.playing && !editor.game_workbench.is_play_session());
        let after_history = history_state(&editor);
        assert!(
            &after_history[..history.len()] == history.as_slice(),
            "existing history was rewritten"
        );
        assert_eq!(
            after_history.len(),
            history.len() + 1,
            "same-path Save As must keep Undo history"
        );
        assert_eq!(fs::read(source_binding).unwrap(), binding);
        assert_eq!(
            fs::read(fixture.root.join("assets/save-as-note.txt")).unwrap(),
            b"author resource"
        );
    }

    #[test]
    fn save_as_copy_publishes_json_candidate_binding_and_resources_before_adoption() {
        let (fixture, mut editor) = Fixture::new(true);
        let ctx = egui::Context::default();
        let candidate = stage_save_as_json_draft(&fixture, &mut editor);
        let state = file_command_state(&editor);
        let source_json = module_engine_project::hash_file(&fixture.path).unwrap();
        let source_binding = crate::distribution::project_binding_path(&fixture.path).unwrap();
        let binding = fs::read(&source_binding).unwrap();
        let destination = fixture.root.join("Копия-😀").join("игра.json");
        editor.workflow.picker_result = Some(Ok(Some(destination.clone())));
        editor.dispatch_command(Command::SaveAs, &ctx);
        assert_file_command_state(&editor, &state, "copy dispatch");
        assert!(!destination.exists());
        drain_file_job(&mut editor, &ctx);
        assert!(!editor.workflow.show_report, "{}", editor.workflow.report);
        let destination = destination.canonicalize().unwrap();
        assert_eq!(Path::new(&editor.path), destination);
        assert_copy_candidate(&project::read(&destination).unwrap(), &candidate);
        assert_copy_candidate(&editor.document, &candidate);
        assert!(
            editor.workflow.saved == editor.document,
            "copy saved boundary differs"
        );
        assert!(!editor.json_dirty && !editor.dirty);
        assert_eq!(
            editor.project_asset_root().canonicalize().unwrap(),
            destination.parent().unwrap()
        );
        assert_eq!(
            module_engine_project::hash_file(&fixture.path).unwrap(),
            source_json
        );
        assert_eq!(fs::read(source_binding).unwrap(), binding);
        assert_eq!(
            fs::read(crate::distribution::project_binding_path(&destination).unwrap()).unwrap(),
            binding
        );
        assert_eq!(
            fs::read(
                destination
                    .parent()
                    .unwrap()
                    .join("assets/save-as-note.txt")
            )
            .unwrap(),
            b"author resource"
        );
        AssetManifest::from_value(&candidate.asset_manifest)
            .unwrap()
            .verify(destination.parent().unwrap())
            .unwrap();
        assert_eq!(editor.workflow.recent.paths[0], destination);
        let adopted = file_command_state(&editor);
        editor.workflow.picker_result = Some(Ok(None));
        editor.dispatch_command(Command::SaveAs, &ctx);
        drain_file_job(&mut editor, &ctx);
        assert_file_command_state(&editor, &adopted, "post-copy cancelled Save As");
        assert_eq!(
            editor.workflow.picker_requests.last().unwrap().1,
            destination
        );
    }

    #[test]
    fn save_as_invalid_json_rejects_before_picker_without_applying_or_saving() {
        let (fixture, mut editor) = Fixture::new(true);
        let ctx = egui::Context::default();
        stage_save_as_json_draft(&fixture, &mut editor);
        editor.json_draft = "{ incomplete JSON".into();
        let state = file_command_state(&editor);
        let files = fixture_files(&fixture.root);
        editor.workflow.picker_result = Some(Ok(None));
        editor.dispatch_command(Command::SaveAs, &ctx);
        assert_file_command_state(&editor, &state, "invalid JSON Save As");
        assert_eq!(fixture_files(&fixture.root), files);
        assert!(editor.workflow.picker_requests.is_empty());
        assert!(editor.workflow.picker_result.is_some());
        assert!(editor.workflow.job.is_none() && editor.workflow.show_report);
    }

    fn choose_new_project_form(editor: &mut Editor, ctx: &egui::Context, label: &str) {
        let mut target = None;
        for _ in 0..2 {
            let output = ctx.run_ui(
                egui::RawInput {
                    focused: true,
                    ..Default::default()
                },
                |_| {
                    editor.draw_workflow_modals(ctx);
                },
            );
            target = output.shapes.iter().find_map(|shape| match &shape.shape {
                egui::Shape::Text(text) if text.galley.text() == label => {
                    Some(text.pos + text.galley.size() * 0.5)
                }
                _ => None,
            });
            output.drop_without_applying_deltas();
        }
        let pos = target.unwrap_or_else(|| panic!("Missing form action {label}"));
        let output = ctx.run_ui(
            egui::RawInput {
                focused: true,
                events: vec![
                    Event::PointerMoved(pos),
                    Event::PointerButton {
                        pos,
                        button: egui::PointerButton::Primary,
                        pressed: true,
                        modifiers: Default::default(),
                    },
                    Event::PointerButton {
                        pos,
                        button: egui::PointerButton::Primary,
                        pressed: false,
                        modifiers: Default::default(),
                    },
                ],
                ..Default::default()
            },
            |_| {
                editor.draw_workflow_modals(ctx);
            },
        );
        output.drop_without_applying_deltas();
    }

    #[test]
    fn new_project_form_cancel_keeps_authoring_history_and_never_opens_picker() {
        let (fixture, mut editor) = Fixture::new(true);
        let ctx = egui::Context::default();
        editor_ui::configure(&ctx);
        let document = editor.document.clone();
        let history = editor.history.current_id();
        let bytes = fs::read(&fixture.path).unwrap();
        editor.dispatch_command(Command::NewEmpty, &ctx);
        assert!(editor.workflow.new_project_dialog.is_some());
        assert!(editor.workflow.blocks_document_edits());
        choose_new_project_form(&mut editor, &ctx, "Cancel");
        assert!(editor.workflow.new_project_dialog.is_none());
        assert!(editor.workflow.picker_requests.is_empty());
        assert_eq!(editor.document, document);
        assert_eq!(editor.history.current_id(), history);
        assert_eq!(fs::read(&fixture.path).unwrap(), bytes);
    }

    #[test]
    fn new_save_as_recent_repeated_dialogs_use_current_unicode_project_path() {
        let (fixture, mut editor) = Fixture::new(true);
        let ctx = egui::Context::default();
        let cwd = std::env::current_dir().unwrap();
        let original_files = fixture_files(&fixture.root);
        let new_folder = fixture.root.join("Новая-😀");
        editor.workflow.picker_result = Some(Ok(Some(new_folder.clone())));
        editor.dispatch_command(Command::NewEmpty, &ctx);
        choose_new_project_form(&mut editor, &ctx, "Create");
        drain_file_job(&mut editor, &ctx);
        assert!(!editor.workflow.show_report, "{}", editor.workflow.report);
        let new_path = new_folder.join("project.json").canonicalize().unwrap();
        assert_eq!(Path::new(&editor.path), new_path);
        assert_eq!(editor.workflow.recent.paths[0], new_path);
        check_workflow_dialog_folder(&new_path);

        fs::create_dir_all(new_folder.join("assets")).unwrap();
        fs::write(new_folder.join("assets/note.txt"), b"new project resource").unwrap();
        let mut manifest = AssetManifest::from_value(&editor.document.asset_manifest).unwrap();
        manifest
            .register("chain-note", "assets/note.txt", &new_folder)
            .unwrap();
        editor.document.asset_manifest = serde_json::to_value(manifest).unwrap();
        editor.changed(false);
        let copy = fixture.root.join("Копия-😀").join("копия.json");
        editor.workflow.picker_result = Some(Ok(Some(copy.clone())));
        editor.dispatch_command(Command::SaveAs, &ctx);
        drain_file_job(&mut editor, &ctx);
        assert!(!editor.workflow.show_report, "{}", editor.workflow.report);
        let copy = copy.canonicalize().unwrap();
        assert_eq!(Path::new(&editor.path), copy);
        assert_eq!(editor.workflow.recent.paths[0], copy);
        assert_eq!(editor.workflow.picker_requests.last().unwrap().1, new_path);
        assert_eq!(
            fs::read(copy.parent().unwrap().join("assets/note.txt")).unwrap(),
            b"new project resource"
        );
        check_workflow_dialog_folder(&copy);

        // Recent Projects dispatches the same guarded OpenPath action, without
        // choosing a second path through a native picker.
        assert!(editor.workflow.recent.paths.contains(&new_path));
        editor.request_action(Action::OpenPath(new_path.clone()), &ctx);
        assert!(!editor.workflow.show_report, "{}", editor.workflow.report);
        assert_eq!(Path::new(&editor.path), new_path);
        assert_eq!(editor.workflow.recent.paths[0], new_path);
        for command in [
            Command::Open,
            Command::SaveAs,
            Command::NewEmpty,
            Command::ExportSource,
        ] {
            let before = file_command_state(&editor);
            editor.workflow.picker_result = Some(Ok(None));
            editor.dispatch_command(command, &ctx);
            if command == Command::NewEmpty {
                choose_new_project_form(&mut editor, &ctx, "Create");
            }
            drain_file_job(&mut editor, &ctx);
            assert!(!editor.workflow.show_report, "{}", editor.workflow.report);
            assert_file_command_state(&editor, &before, "post-Recent cancelled picker");
            let (purpose, initial) = editor.workflow.picker_requests.last().unwrap();
            assert_eq!(initial, &new_path);
            assert!(matches!(
                (command, purpose),
                (Command::Open, DialogPurpose::Open)
                    | (Command::SaveAs, DialogPurpose::SaveAs)
                    | (Command::NewEmpty, DialogPurpose::New(_))
                    | (
                        Command::ExportSource,
                        DialogPurpose::Export(ExportKind::Source)
                    )
            ));
            check_workflow_dialog_folder(initial);
        }
        for (relative, expected) in original_files {
            assert_eq!(
                module_engine_project::hash_file(&fixture.root.join(&relative)).unwrap(),
                expected,
                "original changed: {}",
                relative.display()
            );
        }
        assert_eq!(std::env::current_dir().unwrap(), cwd);
    }

    fn check_workflow_dialog_folder(project: &Path) {
        let folder = project.parent().unwrap();
        assert!(folder.is_dir());
        let hint = crate::native_dialogs::initial_directory(folder).expect("existing picker hint");
        assert_eq!(hint.canonicalize().unwrap(), folder.canonicalize().unwrap());
    }

    fn stage_save_as_json_draft(fixture: &Fixture, editor: &mut Editor) -> GraphDocument {
        fs::create_dir_all(fixture.root.join("assets")).unwrap();
        fs::write(
            fixture.root.join("assets/save-as-note.txt"),
            b"author resource",
        )
        .unwrap();
        let mut manifest = AssetManifest::from_value(&editor.document.asset_manifest).unwrap();
        manifest
            .register("save-as-note", "assets/save-as-note.txt", &fixture.root)
            .unwrap();
        editor.document.asset_manifest = serde_json::to_value(manifest).unwrap();
        edit_name(editor);
        editor.flush_history();
        let mut candidate = editor.document.clone();
        candidate.name = "Pending JSON candidate".into();
        let game = candidate.game.as_mut().unwrap();
        game.scenes.get_mut(&game.entry_scene.clone()).unwrap().name =
            "Changed only in JSON draft".into();
        editor
            .validate_candidate(&candidate, editor.can_author_engine())
            .unwrap();
        editor.json_draft = serde_json::to_string_pretty(&candidate).unwrap();
        editor.json_dirty = true;
        editor.playing = true;
        // Exercise the public Play lifecycle state without constructing a Host,
        // renderer, compiled Custom or subprocess for this file-command test.
        editor.game_workbench.tick(0., true).unwrap();
        assert!(editor.game_workbench.is_play_session());
        candidate
    }

    fn history_state(editor: &Editor) -> Vec<(u64, String, GraphDocument)> {
        editor
            .history
            .entries()
            .iter()
            .map(|entry| (entry.id, entry.label.clone(), entry.document.clone()))
            .collect()
    }
    fn file_command_state(editor: &Editor) -> serde_json::Value {
        serde_json::json!({
            "document":editor.document,"path":editor.path,"json_draft":editor.json_draft,
            "json_dirty":editor.json_dirty,"dirty":editor.dirty,"history":history_state(editor),
            "history_cursor":editor.history.cursor(),"history_dirty":editor.history_dirty,
            "saved":editor.workflow.saved,"policy":editor.policy_baseline,
            "playing":editor.playing,"play_session":editor.game_workbench.is_play_session(),
            "recent":editor.workflow.recent,"time":editor.time,
            "module_document_instance":editor.module_document_instance,
            "source_files":format!("{:?}", editor.source_files),
        })
    }
    fn assert_file_command_state(editor: &Editor, expected: &serde_json::Value, stage: &str) {
        let actual = file_command_state(editor);
        for (field, value) in expected.as_object().unwrap() {
            assert!(actual.get(field) == Some(value), "{stage}: changed {field}");
        }
    }
    fn fixture_files(root: &Path) -> BTreeMap<PathBuf, String> {
        fn visit(root: &Path, folder: &Path, result: &mut BTreeMap<PathBuf, String>) {
            for entry in fs::read_dir(folder).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    visit(root, &path, result);
                } else {
                    result.insert(
                        path.strip_prefix(root).unwrap().into(),
                        module_engine_project::hash_file(&path).unwrap(),
                    );
                }
            }
        }
        let mut result = BTreeMap::new();
        visit(root, root, &mut result);
        result
    }
    fn drain_file_job(editor: &mut Editor, ctx: &egui::Context) {
        let started = Instant::now();
        while editor.workflow.job.is_some() {
            assert!(
                started.elapsed() < std::time::Duration::from_secs(15),
                "file command worker timed out"
            );
            ctx.run_ui(egui::RawInput::default(), |ui| {
                editor.workflow_frame(ui.ctx())
            })
            .drop_without_applying_deltas();
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    }

    #[test]
    fn opening_a_graph_keeps_the_authored_project_and_recent_list() {
        let (fixture, mut editor) = Fixture::new(true);
        let accepted = editor.document.clone();
        let history = editor.history.current_id();
        let current = editor.path.clone();
        let recent = editor.workflow.recent.paths.clone();
        let source = fixture.root.join("graph-only.json");
        let mut graph = accepted.clone();
        graph.game = None;
        let bytes = serde_json::to_vec(&graph).unwrap();
        fs::write(&source, &bytes).unwrap();
        assert!(!editor.load_workflow(source.clone()));
        assert!(
            editor.status.contains("missing game section"),
            "{}",
            editor.status
        );
        assert_eq!(editor.path, current);
        assert_eq!(editor.history.current_id(), history);
        assert_eq!(editor.document, accepted);
        assert_eq!(editor.workflow.recent.paths, recent);
        assert_eq!(fs::read(source).unwrap(), bytes);
    }

    #[test]
    fn canceled_picker_and_failed_open_preserve_working_path_document_and_history() {
        let (fixture, mut editor) = Fixture::new(false);
        let ctx = egui::Context::default();
        edit_name(&mut editor);
        editor.flush_history();
        let working = editor.document.clone();
        let path = editor.path.clone();
        let history_len = editor.history.entries().len();
        editor.complete_dialog(DialogPurpose::Open, None, &ctx);
        editor.complete_dialog(
            DialogPurpose::New(workspace_files::ProjectTemplate::Empty),
            None,
            &ctx,
        );
        assert_eq!(editor.path, path);
        assert_eq!(editor.document, working);
        assert_eq!(editor.history.entries().len(), history_len);
        assert!(editor.has_unsaved_work());
        // No native picker is spawned: use the same guarded path with a missing
        // Recent entry. Declining Save must not discard edits before load succeeds.
        editor.request_action(Action::OpenPath(fixture.root.join("missing.json")), &ctx);
        assert!(editor.workflow.guard.is_some());
        editor.resolve_guard(1, &ctx);
        assert_eq!(editor.path, path);
        assert_eq!(editor.document, working);
        assert_eq!(editor.history.entries().len(), history_len);
        assert!(editor.has_unsaved_work());
        assert!(editor.workflow.show_report);
        assert!(editor.workflow.job.is_none());
    }

    #[test]
    fn project_undo_works_with_viewport_focus_but_text_undo_stays_in_text_edit() {
        let (_fixture, mut editor) = Fixture::new(false);
        let ctx = egui::Context::default();
        let original_name = editor.document.name.clone();
        let mut text = "seed".to_owned();
        edit_name(&mut editor);
        keyboard_frame(&ctx, &mut editor, &mut text, false, 0., vec![]);
        assert!(ctx.egui_wants_keyboard_input());
        assert!(!ctx.text_edit_focused());
        keyboard_frame(
            &ctx,
            &mut editor,
            &mut text,
            false,
            0.1,
            vec![key(Key::Z, Modifiers::COMMAND)],
        );
        assert_eq!(editor.document.name, original_name);

        edit_name(&mut editor);
        let working = editor.document.clone();
        keyboard_frame(&ctx, &mut editor, &mut text, true, 1., vec![]);
        assert!(ctx.text_edit_focused());
        keyboard_frame(
            &ctx,
            &mut editor,
            &mut text,
            true,
            1.1,
            vec![Event::Text("a".into())],
        );
        keyboard_frame(&ctx, &mut editor, &mut text, true, 2.1, vec![]);
        let first_edit = text.clone();
        keyboard_frame(
            &ctx,
            &mut editor,
            &mut text,
            true,
            2.2,
            vec![Event::Text("b".into())],
        );
        keyboard_frame(&ctx, &mut editor, &mut text, true, 3.2, vec![]);
        assert_ne!(text, first_edit);
        let before_undo = text.clone();
        keyboard_frame(
            &ctx,
            &mut editor,
            &mut text,
            true,
            3.3,
            vec![key(Key::Z, Modifiers::COMMAND)],
        );
        assert_ne!(
            text, before_undo,
            "TextEdit must receive the unconsumed Undo key"
        );
        assert_eq!(editor.document, working);
        assert!(editor.history_dirty);
    }

    #[test]
    fn operation_report_blocks_file_shortcuts_and_project_undo() {
        let (fixture, mut editor) = Fixture::new(false);
        let ctx = egui::Context::default();
        edit_name(&mut editor);
        let working = editor.document.clone();
        let on_disk = fs::read(&fixture.path).unwrap();
        let mut text = String::new();
        editor.workflow.report = "A completed operation report".into();
        editor.workflow.show_report = true;
        for (index, command) in [Key::O, Key::N, Key::S, Key::Z].into_iter().enumerate() {
            keyboard_frame(
                &ctx,
                &mut editor,
                &mut text,
                false,
                index as f64,
                vec![key(command, Modifiers::COMMAND)],
            );
        }
        assert_eq!(editor.document, working);
        assert_eq!(fs::read(&fixture.path).unwrap(), on_disk);
        assert!(editor.has_unsaved_work());
        assert!(editor.workflow.guard.is_none());
        assert!(editor.workflow.job.is_none());
        assert!(!editor.workflow.allow_close);
    }

    #[test]
    fn windows_commands_stay_in_selected_workspace_and_capture_seeds_active_area() {
        let (_fixture, mut editor) = Fixture::new(false);
        editor.workspace = WorkspaceKind::Project;
        editor.project_layout = DockLayout::single(EditorType::Scene);
        editor.project_panes.clear();
        editor.engine_layout = DockLayout::single(EditorType::ModuleGraph);
        let engine_before = editor.engine_layout.clone();
        let document_before = editor.document.clone();
        editor.open_window(EditorType::ModuleGraph);
        assert_eq!(editor.workspace, WorkspaceKind::Project);
        assert_eq!(editor.engine_layout, engine_before);
        assert_eq!(
            editor.project_layout.panes().first(),
            Some(&(1, EditorType::Scene))
        );
        let active = editor.active_window().unwrap();
        assert_eq!(editor.project_layout.panes().len(), 2);
        editor.open_window(EditorType::ModuleGraph);
        assert_eq!(editor.active_window(), Some(active));
        assert_eq!(editor.project_layout.panes().len(), 2);
        editor.graph_canvas.zoom = 0.83;
        editor.seed_capture_pane();
        assert!(editor.project_panes.contains_key(&active));
        assert!(!editor.project_panes.contains_key(&1));
        assert_eq!(editor.project_panes[&active].graph_canvas.zoom, 0.83);
        assert_eq!(editor.document, document_before);

        editor.workspace = WorkspaceKind::Engine;
        editor.open_window(EditorType::ModuleGraph);
        assert_eq!(editor.workspace, WorkspaceKind::Engine);
        assert_eq!(editor.engine_layout, engine_before);
        assert_eq!(editor.active_window(), Some(1));
        assert_eq!(editor.project_layout.panes().len(), 2);
    }

    #[test]
    fn local_gameplay_graph_draft_requires_resolution_before_save_and_continue() {
        let (fixture, mut editor) = Fixture::new(true);
        let ctx = egui::Context::default();
        // Give Undo a real execution change that would invalidate a pending draft.
        editor.document.game.as_mut().unwrap().execution.stages[0]
            .name
            .push_str(" applied");
        editor.changed(false);
        editor.flush_history();
        project::save(&fixture.path, &editor.document).unwrap();
        editor.workflow.saved = editor.document.clone();
        let original = editor.document.clone();
        let stage_name = original.game.as_ref().unwrap().execution.stages[0]
            .name
            .clone();
        fn frame(
            ctx: &egui::Context,
            editor: &mut Editor,
            root: &Path,
            time: f64,
            events: Vec<Event>,
        ) -> egui::FullOutput {
            ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1600., 2000.))),
                    time: Some(time),
                    focused: true,
                    events,
                    ..Default::default()
                },
                |ui| {
                    assert!(!editor.game_workbench.systems_ui(
                        ui,
                        &mut editor.document,
                        root,
                        &editor.registry
                    ));
                },
            )
        }
        fn text_point(output: egui::FullOutput, label: &str) -> Pos2 {
            let point = output.shapes.iter().find_map(|shape| {
                if let egui::Shape::Text(text) = &shape.shape
                    && text.galley.text() == label
                    && shape
                        .clip_rect
                        .contains(text.pos + text.galley.size() * 0.5)
                {
                    Some(text.pos + text.galley.size() * 0.5)
                } else {
                    None
                }
            });
            output.drop_without_applying_deltas();
            point.unwrap_or_else(|| panic!("Visible UI text not found: {label}"))
        }
        fn pointer(point: Pos2, pressed: bool) -> Vec<Event> {
            vec![
                Event::PointerMoved(point),
                Event::PointerButton {
                    pos: point,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: Modifiers::NONE,
                },
            ]
        }
        frame(&ctx, &mut editor, &fixture.root, 0., vec![]).drop_without_applying_deltas();
        let output = frame(&ctx, &mut editor, &fixture.root, 0.1, vec![]);
        let header = text_point(output, "Stages, order and declared resources");
        // Open the actual collapsing header; guessing its private auto-ID would
        // accidentally target the canvas node also labelled "Input".
        frame(&ctx, &mut editor, &fixture.root, 0.2, pointer(header, true))
            .drop_without_applying_deltas();
        frame(
            &ctx,
            &mut editor,
            &fixture.root,
            0.3,
            pointer(header, false),
        )
        .drop_without_applying_deltas();
        let output = frame(&ctx, &mut editor, &fixture.root, 1., vec![]);
        let stage = text_point(output, &stage_name);
        frame(&ctx, &mut editor, &fixture.root, 1.1, pointer(stage, true))
            .drop_without_applying_deltas();
        frame(&ctx, &mut editor, &fixture.root, 1.2, pointer(stage, false))
            .drop_without_applying_deltas();
        assert!(
            ctx.text_edit_focused(),
            "Stage-name TextEdit must receive the pointer gesture"
        );
        frame(
            &ctx,
            &mut editor,
            &fixture.root,
            1.3,
            vec![Event::Text(" changed locally".into())],
        )
        .drop_without_applying_deltas();
        assert!(editor.game_workbench.has_graph_draft());
        assert_eq!(editor.document, original);
        assert!(editor.has_unsaved_work());
        let history_cursor = editor.history.cursor();
        assert!(editor.history.can_undo());
        editor.dispatch_command(Command::Undo, &ctx);
        editor.undo();
        editor.redo();
        assert_eq!(editor.history.cursor(), history_cursor);
        assert_eq!(editor.document, original);
        assert!(editor.game_workbench.has_graph_draft());
        let mut json_candidate = original.clone();
        json_candidate.game.as_mut().unwrap().execution.stages[0].name = "JSON replacement".into();
        editor.json_draft = serde_json::to_string_pretty(&json_candidate).unwrap();
        editor.json_dirty = true;
        assert!(!editor.save_workflow());
        assert!(!editor.apply_json());
        assert!(editor.json_dirty);
        assert_eq!(editor.document, original);
        assert!(editor.game_workbench.has_graph_draft());
        editor.discard_json_draft();
        editor.dispatch_command(Command::Quit, &ctx);
        editor.resolve_guard(0, &ctx);
        assert!(matches!(editor.workflow.guard, Some(Action::Quit)));
        assert!(!editor.workflow.allow_close);
        assert!(editor.game_workbench.has_graph_draft());
        assert_eq!(editor.document, original);
        assert_eq!(crate::project::read(&fixture.path).unwrap(), original);
        editor.resolve_guard(2, &ctx);
        assert!(
            editor.game_workbench.has_graph_draft(),
            "Cancel only dismisses the guard"
        );
        let library_ctx = egui::Context::default();
        let library_frame = |editor: &mut Editor, events| {
            library_ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(900., 1800.))),
                    events,
                    ..Default::default()
                },
                |ui| {
                    editor.draw_workflow_toolbar(ui);
                    editor.library(ui);
                },
            )
        };
        let file = text_point(library_frame(&mut editor, vec![]), "File");
        for pressed in [true, false] {
            library_frame(&mut editor, pointer(file, pressed)).drop_without_applying_deltas();
        }
        library_frame(&mut editor, vec![]).drop_without_applying_deltas();
        let submenu = text_point(library_frame(&mut editor, vec![]), "Export");
        for pressed in [true, false] {
            library_frame(&mut editor, pointer(submenu, pressed)).drop_without_applying_deltas();
        }
        library_frame(&mut editor, vec![]).drop_without_applying_deltas();
        let export = text_point(library_frame(&mut editor, vec![]), "Full source project…");
        for pressed in [true, false] {
            library_frame(&mut editor, pointer(export, pressed)).drop_without_applying_deltas();
        }
        assert!(matches!(
            editor.workflow.guard,
            Some(Action::Export(ExportKind::Source))
        ));
        assert!(
            editor.workflow.job.is_none(),
            "Export menu must not export synchronously or open a picker before resolving the draft"
        );
        editor.resolve_guard(0, &library_ctx);
        assert!(matches!(
            editor.workflow.guard,
            Some(Action::Export(ExportKind::Source))
        ));
        assert!(editor.game_workbench.has_graph_draft());
        assert_eq!(crate::project::read(&fixture.path).unwrap(), original);
        editor.resolve_guard(2, &library_ctx);
    }

    #[test]
    fn node_parameter_ui_retains_selection_save_export_cancel_and_one_undo() {
        let (fixture, mut editor) = Fixture::new(false);
        let original = editor.document.clone();
        let original_bytes = fs::read(&fixture.path).unwrap();
        let ctx = egui::Context::default();
        configure_style(&ctx);
        ctx.style_mut_of(egui::Theme::Dark, |style| style.animation_time = 0.);
        editor.graph_canvas.zoom = 0.65;
        editor.graph_canvas.pan = Vec2::ZERO;
        fn frame(
            editor: &mut Editor,
            ctx: &egui::Context,
            events: Vec<egui::Event>,
        ) -> egui::FullOutput {
            ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        Vec2::new(1400., 1100.),
                    )),
                    focused: true,
                    events,
                    ..Default::default()
                },
                |ui| {
                    editor.workflow_shortcuts(ctx);
                    editor.draw_workflow_toolbar(ui);
                    ui.add_enabled_ui(!editor.workflow.blocks_document_edits(), |ui| {
                        for (id, rect) in [
                            (
                                0,
                                egui::Rect::from_min_max(
                                    egui::pos2(8., 120.),
                                    egui::pos2(810., 1050.),
                                ),
                            ),
                            (
                                1,
                                egui::Rect::from_min_max(
                                    egui::pos2(830., 120.),
                                    egui::pos2(1390., 1050.),
                                ),
                            ),
                        ] {
                            ui.scope_builder(
                                egui::UiBuilder::new()
                                    .id_salt(("node-draft-fixture", id))
                                    .max_rect(rect),
                                |ui| {
                                    ui.set_clip_rect(rect);
                                    if id == 0 {
                                        editor.graph_panel(ui);
                                    } else {
                                        editor.node_inspector(ui);
                                    }
                                },
                            );
                        }
                    });
                    editor.draw_workflow_modals(ctx);
                },
            )
        }
        fn point(output: egui::FullOutput, label: &str) -> egui::Pos2 {
            let result = output.shapes.iter().find_map(|shape| match &shape.shape {
                egui::Shape::Text(text) if text.galley.text() == label => {
                    let p = text.pos + text.galley.size() * 0.5;
                    shape.clip_rect.contains(p).then_some(p)
                }
                _ => None,
            });
            output.drop_without_applying_deltas();
            result.unwrap_or_else(|| panic!("Visible control missing: {label}"))
        }
        fn click(editor: &mut Editor, ctx: &egui::Context, p: egui::Pos2) {
            frame(editor, ctx, vec![egui::Event::PointerMoved(p)]).drop_without_applying_deltas();
            for pressed in [true, false] {
                frame(
                    editor,
                    ctx,
                    vec![egui::Event::PointerButton {
                        pos: p,
                        button: egui::PointerButton::Primary,
                        pressed,
                        modifiers: Default::default(),
                    }],
                )
                .drop_without_applying_deltas();
            }
            frame(editor, ctx, vec![]).drop_without_applying_deltas();
        }
        fn key(key: Key) -> egui::Event {
            egui::Event::Key {
                key,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: Modifiers::COMMAND,
            }
        }
        frame(&mut editor, &ctx, vec![]).drop_without_applying_deltas();
        let base = editor.graph_canvas.layout.headers["base"].center();
        click(&mut editor, &ctx, base);
        assert_eq!(editor.graph_canvas.selected.as_deref(), Some("base"));
        let header = point(frame(&mut editor, &ctx, vec![]), "Module parameters (JSON)");
        click(&mut editor, &ctx, header);
        let key_id = vec!["base".into()];
        let initial = serde_json::to_string_pretty(
            &original
                .root
                .nodes
                .iter()
                .find(|n| n.id == "base")
                .unwrap()
                .params,
        )
        .unwrap();
        let text = point(frame(&mut editor, &ctx, vec![]), &initial);
        click(&mut editor, &ctx, text);
        assert!(ctx.text_edit_focused());
        let edit = "{\"value\":2.0,\"unknown\":null}";
        frame(
            &mut editor,
            &ctx,
            vec![key(Key::A), egui::Event::Text(edit.into())],
        )
        .drop_without_applying_deltas();
        assert!(editor.node_drafts.has_pending());
        assert_eq!(editor.document, original);
        let world = editor.graph_canvas.layout.headers["world"].center();
        click(&mut editor, &ctx, world);
        click(&mut editor, &ctx, base);
        assert_eq!(
            editor
                .node_drafts
                .view(
                    &key_id,
                    "scalar.value",
                    &original
                        .root
                        .nodes
                        .iter()
                        .find(|n| n.id == "base")
                        .unwrap()
                        .params
                )
                .0,
            edit
        );
        frame(&mut editor, &ctx, vec![key(Key::S)]).drop_without_applying_deltas();
        assert!(
            editor.status.contains("module parameter drafts"),
            "{}",
            editor.status
        );
        assert_eq!(fs::read(&fixture.path).unwrap(), original_bytes);
        assert!(editor.workflow.show_report);
        let close = point(frame(&mut editor, &ctx, vec![]), "Close");
        click(&mut editor, &ctx, close);
        assert!(!editor.workflow.show_report);
        let file = point(frame(&mut editor, &ctx, vec![]), "File");
        click(&mut editor, &ctx, file);
        let export = point(frame(&mut editor, &ctx, vec![]), "Export");
        click(&mut editor, &ctx, export);
        let source = point(frame(&mut editor, &ctx, vec![]), "Full source project…");
        click(&mut editor, &ctx, source);
        assert!(matches!(
            editor.workflow.guard,
            Some(Action::Export(ExportKind::Source))
        ));
        assert!(editor.workflow.job.is_none());
        let cancel = point(frame(&mut editor, &ctx, vec![]), "Cancel");
        click(&mut editor, &ctx, cancel);
        assert!(editor.workflow.guard.is_none());
        assert!(editor.node_drafts.has_pending());
        assert_eq!(editor.document, original);
        let cursor = editor.history.cursor();
        let apply = point(frame(&mut editor, &ctx, vec![]), "Apply parameters");
        click(&mut editor, &ctx, apply);
        assert!(!editor.node_drafts.has_pending(), "{}", editor.status);
        assert_eq!(
            editor
                .document
                .root
                .nodes
                .iter()
                .find(|n| n.id == "base")
                .unwrap()
                .params,
            serde_json::json!({"value":2.0,"unknown":null})
        );
        assert_eq!(editor.history.cursor(), cursor + 1);
        let accepted = editor.document.clone();
        editor.undo();
        assert_eq!(editor.document, original);
        editor.redo();
        assert_eq!(editor.document, accepted);
        let cursor = editor.history.cursor();
        assert!(!editor.apply_node_parameters(&key_id).unwrap());
        assert_eq!(editor.history.cursor(), cursor);
        let current = editor
            .document
            .root
            .nodes
            .iter()
            .find(|n| n.id == "base")
            .unwrap()
            .params
            .clone();
        editor.node_drafts.update(
            key_id.clone(),
            "scalar.value",
            &current,
            "{\"value\":4.0}".into(),
        );
        editor
            .document
            .root
            .nodes
            .iter_mut()
            .find(|n| n.id == "base")
            .unwrap()
            .params["value"] = serde_json::json!(3.0);
        let external = editor.document.clone();
        assert!(editor.apply_node_parameters(&key_id).is_err());
        assert_eq!(editor.document, external);
        frame(&mut editor, &ctx, vec![]).drop_without_applying_deltas();
        let base = editor.graph_canvas.layout.headers["base"].center();
        click(&mut editor, &ctx, base);
        let discard = point(frame(&mut editor, &ctx, vec![]), "Discard parameters");
        click(&mut editor, &ctx, discard);
        assert!(!editor.node_drafts.has_pending());
        assert_eq!(editor.document, external);
        assert_eq!(fs::read(&fixture.path).unwrap(), original_bytes);
        editor
            .node_drafts
            .update(key_id, "scalar.value", &current, "{".into());
        editor.adopt_module_tool_document();
        assert!(
            !editor.node_drafts.has_pending(),
            "New document adoption must clear only the previous document's parameter cache"
        );
    }

    fn model_with_unsupported_relocation() -> Vec<u8> {
        let glb = include_bytes!("../../../assets/models/demo_crystal.glb");
        let length = u32::from_le_bytes(glb[12..16].try_into().unwrap()) as usize;
        let mut json: serde_json::Value = serde_json::from_slice(&glb[20..20 + length]).unwrap();
        json["extensionsUsed"] = serde_json::json!(["CUSTOM_optional_extension"]);
        let mut json = serde_json::to_vec(&json).unwrap();
        while !json.len().is_multiple_of(4) {
            json.push(b' ');
        }
        let binary = &glb[20 + length..];
        let total = 20 + json.len() + binary.len();
        let mut encoded = b"glTF".to_vec();
        encoded.extend(2u32.to_le_bytes());
        encoded.extend((total as u32).to_le_bytes());
        encoded.extend((json.len() as u32).to_le_bytes());
        encoded.extend(b"JSON");
        encoded.extend(json);
        encoded.extend(binary);
        encoded
    }

    #[test]
    fn importer_commits_a_nested_gltf_closure_and_replays_the_exact_files() {
        let (fixture, mut editor) = Fixture::new(false);
        let source = fixture.owner.join("model-source");
        fs::create_dir_all(source.join("textures")).unwrap();
        let glb = include_bytes!("../../../assets/models/demo_crystal.glb");
        let len = u32::from_le_bytes(glb[12..16].try_into().unwrap()) as usize;
        let mut model: serde_json::Value = serde_json::from_slice(&glb[20..20 + len]).unwrap();
        let binary = &glb[28 + len..];
        let index = model["images"][0]["bufferView"].as_u64().unwrap() as usize;
        let view = &model["bufferViews"][index];
        let offset = view["byteOffset"].as_u64().unwrap() as usize;
        let size = view["byteLength"].as_u64().unwrap() as usize;
        fs::write(
            source.join("textures/image.png"),
            &binary[offset..offset + size],
        )
        .unwrap();
        fs::write(source.join("geometry.bin"), binary).unwrap();
        model["buffers"][0]["uri"] = serde_json::json!("geometry.bin");
        model["images"][0] = serde_json::json!({"uri":"textures/image.png"});
        let selected = source.join("model.gltf");
        fs::write(&selected, serde_json::to_vec(&model).unwrap()).unwrap();

        // Undo returns to the accepted catalog, including the first scan's
        // normalization of an empty manifest. Establish it before this edit.
        let mut indexed = editor.document.clone();
        AssetWorkspace::new(&fixture.root, [])
            .unwrap()
            .synchronize(&mut indexed)
            .unwrap();
        editor.accept_asset_index(indexed);
        assert!(editor.save_workflow(), "{}", editor.status);
        let before = editor.document.clone();
        let initial = AssetManifest::from_value(&before.asset_manifest).unwrap();
        let ctx = egui::Context::default();
        editor.perform_asset_action_with_picker(
            BrowserAction::Import {
                folder: "assets".into(),
            },
            &ctx,
            |_| Ok(Some(selected)),
        );
        drain_file_job(&mut editor, &ctx);
        assert!(!editor.workflow.show_report, "{}", editor.workflow.report);
        let after = editor.document.clone();
        let manifest = AssetManifest::from_value(&after.asset_manifest).unwrap();
        let added: Vec<_> = manifest
            .assets
            .iter()
            .filter(|(id, _)| !initial.assets.contains_key(*id))
            .map(|(_, entry)| entry)
            .collect();
        assert_eq!(added.len(), 3);
        let entry = added
            .iter()
            .find(|e| e.path.ends_with("/model.gltf"))
            .unwrap();
        assert_eq!(entry.dependencies.len(), 2);
        let root = fixture.root.join(&entry.path);
        let directory = root.parent().unwrap();
        let check = |present| {
            for path in ["model.gltf", "geometry.bin", "textures/image.png"] {
                let target = directory.join(path);
                if present {
                    assert_eq!(
                        fs::read(&target).unwrap(),
                        fs::read(source.join(path)).unwrap()
                    );
                } else {
                    assert!(!target.exists());
                }
            }
        };
        check(true);
        assert_eq!(project::read(&fixture.path).unwrap(), after);
        editor.undo();
        assert_eq!(editor.document, before);
        assert_eq!(project::read(&fixture.path).unwrap(), before);
        check(false);
        editor.redo();
        assert_eq!(editor.document, after);
        assert_eq!(project::read(&fixture.path).unwrap(), after);
        check(true);
        let mut library = module_engine_content::ContentLibrary::new(&fixture.root).unwrap();
        let loaded = library.load_model(&entry.path).unwrap();
        assert_eq!(loaded.dependencies.len(), 3);
        #[cfg(feature = "texture-bake")]
        {
            assert!(fixture.root.join(".work/texture-bc").is_dir());
            assert!(
                loaded.primitives[0]
                    .material
                    .base_color_texture
                    .as_ref()
                    .is_some_and(|image| image.blocks.is_some())
            );
        }
    }

    #[test]
    fn asset_import_bounds_the_first_read_before_reserving_a_destination() {
        let (fixture, _) = Fixture::new(false);
        let source = fixture.owner.join("oversize.glb");
        fs::File::create(&source)
            .unwrap()
            .set_len(128 * 1024 * 1024 + 1)
            .unwrap();
        let mut previous = source;
        for extension in ["glb", "gltf", "png", "jpg", "ogg", "hdr"] {
            let path = previous.with_extension(extension);
            if path != previous {
                fs::rename(&previous, &path).unwrap();
            }
            let error =
                import_resource_transaction::<()>(&fixture.root, &path, "assets/refused", |_| {
                    panic!("oversized import reached adoption")
                })
                .unwrap_err();
            assert!(error.contains("128 MiB"), "{extension}: {error}");
            assert!(!fixture.root.join("assets/refused").exists());
            previous = path;
        }
        let encoded = b"small asset";
        fs::write(&previous, encoded).unwrap();
        assert_eq!(
            module_engine_content::import_source_hash(&previous).unwrap(),
            module_engine_project::hash_bytes(encoded)
        );
    }

    #[test]
    fn asset_import_publishes_all_importer_kinds_and_rolls_back_rejected_adoption() {
        use module_engine_project::AssetKind;

        let (fixture, mut editor) = Fixture::new(false);
        let ctx = egui::Context::default();
        let checkout = crate::project::source_root();
        let fixtures = fixture.owner.join("import-sources");
        fs::create_dir(&fixtures).unwrap();
        let hdr = fixtures.join("Panorama.HDR");
        let mut panorama = b"#?RADIANCE\nFORMAT=32-bit_rle_rgbe\n\n-Y 1 +X 2\n".to_vec();
        panorama.extend([128, 64, 32, 130, 0, 128, 0, 127]);
        fs::write(&hdr, panorama).unwrap();
        let submit_import = |editor: &mut Editor, source: PathBuf| {
            editor.perform_asset_action_with_picker(
                BrowserAction::Import {
                    folder: "assets".into(),
                },
                &ctx,
                |_| Ok(Some(source)),
            );
            assert!(editor.workflow.job.is_some(), "{}", editor.status);
            drain_file_job(editor, &ctx);
        };
        for (source, kind) in [
            (
                checkout.join("assets/models/demo_crystal.glb"),
                AssetKind::Model,
            ),
            (
                checkout.join("examples/crate-garden/assets/models/palette.png"),
                AssetKind::Texture,
            ),
            (hdr, AssetKind::Environment),
            (checkout.join("assets/audio/attack.wav"), AssetKind::Audio),
        ] {
            let manifest_before =
                AssetManifest::from_value(&editor.document.asset_manifest).unwrap();
            let cursor = editor.history.cursor();
            submit_import(&mut editor, source.clone());
            assert!(!editor.workflow.show_report, "{}", editor.workflow.report);
            assert_eq!(editor.history.cursor(), cursor + 1);
            let reopened = project::read(&fixture.path).unwrap();
            assert_eq!(reopened.asset_manifest, editor.document.asset_manifest);
            let manifest = AssetManifest::from_value(&reopened.asset_manifest).unwrap();
            assert_eq!(manifest.assets.len(), manifest_before.assets.len() + 1);
            let (_, entry) = manifest
                .assets
                .iter()
                .find(|(id, _)| !manifest_before.assets.contains_key(*id))
                .unwrap();
            assert_eq!(AssetKind::for_path(&entry.path), kind);
            assert_eq!(
                fs::read(fixture.root.join(&entry.path)).unwrap(),
                fs::read(source).unwrap()
            );
        }

        let source = fixtures.join("unsupported.glb");
        fs::write(&source, model_with_unsupported_relocation()).unwrap();
        let document = editor.document.clone();
        let head = editor.history.current_id();
        let cursor = editor.history.cursor();
        let files = fixture_files(&fixture.root);
        let folders = fs::read_dir(fixture.root.join("assets"))
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect::<std::collections::BTreeSet<_>>();

        submit_import(&mut editor, source);
        assert!(editor.workflow.show_report);
        assert!(
            editor
                .workflow
                .report
                .contains("unsupported by safe asset relocation"),
            "{}",
            editor.workflow.report
        );
        assert_eq!(editor.document, document);
        assert_eq!(editor.history.current_id(), head);
        assert_eq!(editor.history.cursor(), cursor);
        assert_eq!(fixture_files(&fixture.root), files);
        assert_eq!(
            fs::read_dir(fixture.root.join("assets"))
                .unwrap()
                .map(|entry| entry.unwrap().file_name())
                .collect::<std::collections::BTreeSet<_>>(),
            folders
        );
    }

    #[test]
    fn asset_import_or_adoption_failure_removes_only_the_fresh_import_directory() {
        let (fixture, mut editor) = Fixture::new(false);
        fs::create_dir_all(fixture.root.join("assets")).unwrap();
        fs::write(fixture.root.join("assets/keep.txt"), b"author bytes").unwrap();
        let workspace = AssetWorkspace::new(&fixture.root, Vec::<String>::new()).unwrap();
        workspace.synchronize(&mut editor.document).unwrap();
        let original = editor.document.clone();
        let source = fixture.root.join("optional.glb");
        fs::write(&source, model_with_unsupported_relocation()).unwrap();
        let Err(error) = import_resource_transaction(&fixture.root, &source, "assets", |path| {
            assert!(
                fixture.root.join(&path).is_file(),
                "the content importer must have succeeded before adoption rejects its extension"
            );
            workspace.adopt_import(&original, &[path])
        }) else {
            panic!("unsupported relocation semantics must reject adoption");
        };
        assert!(error.to_lowercase().contains("extension"), "{error}");
        let files = || {
            fs::read_dir(fixture.root.join("assets"))
                .unwrap()
                .map(|entry| entry.unwrap().file_name())
                .collect::<Vec<_>>()
        };
        assert_eq!(files(), vec![std::ffi::OsString::from("keep.txt")]);
        let wav = crate::project::source_root().join("assets/audio/attack.wav");
        let error = import_resource_transaction::<()>(&fixture.root, &wav, "assets", |_| {
            Err("Injected persistence failure".into())
        })
        .unwrap_err();
        assert_eq!(error, "Injected persistence failure");
        assert_eq!(files(), vec![std::ffi::OsString::from("keep.txt")]);
        fs::write(&source, b"not glb").unwrap();
        assert!(
            import_resource_transaction::<()>(&fixture.root, &source, "assets", |_| panic!(
                "invalid content cannot reach adoption"
            ))
            .is_err()
        );
        assert_eq!(files(), vec![std::ffi::OsString::from("keep.txt")]);
        assert_eq!(
            fs::read(fixture.root.join("assets/keep.txt")).unwrap(),
            b"author bytes"
        );
        assert_eq!(editor.document, original);
    }
    #[test]
    fn merge_revision_save_as_cancel_failure_and_success_use_normal_workflow() {
        for mode in ["cancel", "failure", "copy"] {
            let (fixture, mut editor) = Fixture::empty_game();
            let ours = editor.document.clone();
            let mut theirs = ours.clone();
            theirs.name = "Contributor name".into();
            let base = fixture.bound_document("merge-base.json", &ours);
            let other = fixture.bound_document("merge-theirs.json", &theirs);
            editor.merge_base = base.to_string_lossy().into_owned();
            editor.merge_theirs = other.to_string_lossy().into_owned();
            editor.prepare_merge().unwrap();
            let revision = editor.document_revision;
            let history = editor.history.current_id();
            let source_bytes = fs::read(&fixture.path).unwrap();
            let destination = fixture.root.with_file_name("saved-as").join("project.json");
            if mode == "failure" {
                fs::create_dir_all(&destination).unwrap();
            }
            let path = destination.clone();
            editor.workflow.picker_result = Some(Ok((mode != "cancel").then_some(path)));
            let ctx = egui::Context::default();
            editor.dispatch_command(Command::SaveAs, &ctx);
            drain_file_job(&mut editor, &ctx);
            assert_eq!(fs::read(&fixture.path).unwrap(), source_bytes, "{mode}");
            if mode == "copy" {
                assert_eq!(Path::new(&editor.path), destination.canonicalize().unwrap());
                let published = project::open(&destination).unwrap();
                assert_eq!(editor.document, published);
                // Save As publishes inline scenes as scene files; authored content stays exact.
                assert_copy_candidate(&published, &ours);
                let published_files = fixture_files(destination.parent().unwrap());
                let current_history = (editor.history.current_id(), editor.history.entries().len());
                assert!(editor.apply_prepared_merge().unwrap_err().contains("stale"));
                assert_eq!(
                    (editor.history.current_id(), editor.history.entries().len()),
                    current_history
                );
                assert_eq!(editor.document, published);
                assert_eq!(
                    fixture_files(destination.parent().unwrap()),
                    published_files
                );
            } else {
                assert_eq!(editor.document, ours, "{mode}");
                assert_eq!(editor.document_revision, revision, "{mode}");
                assert_eq!(editor.history.current_id(), history, "{mode}");
                assert!(editor.merge_is_current(), "{mode}");
                assert_eq!(Path::new(&editor.path), fixture.path);
            }
        }
    }
}
