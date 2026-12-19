//! Verification-only state machine driven by frames of the real native Editor.
//! Commands use production handlers; controlled dialog results are not OS input.
use super::*;
use serde_json::{Value, json};

pub(super) struct Capture {
    scenario: String,
    stage: u8,
    frames: u8,
    before: Value,
    pub(super) done: bool,
    startup: Vec<Value>,
    startup_flags: Option<Value>,
}
impl Capture {
    pub(super) fn from_env() -> Option<Self> {
        std::env::var_os("MODULE_ENGINE_UI_SCREENSHOT_TO")?;
        crate::ui_capture::diagnostic_personal_root()
            .ok()
            .flatten()?;
        Some(Self {
            scenario: std::env::var("MODULE_ENGINE_V050_CASE").ok()?,
            stage: 0,
            frames: 0,
            before: Value::Null,
            done: false,
            startup: Vec::new(),
            startup_flags: None,
        })
    }
}
pub(super) fn files(root: &Path) -> Value {
    fn visit(root: &Path, at: &Path, out: &mut BTreeMap<String, String>) {
        for entry in fs::read_dir(at).unwrap() {
            let path = entry.unwrap().path();
            let relative = path.strip_prefix(root).unwrap();
            if relative
                .components()
                .any(|c| matches!(c.as_os_str().to_str(), Some(".work" | ".user")))
            {
                continue;
            }
            if path.is_dir() {
                visit(root, &path, out);
            } else {
                out.insert(
                    relative.to_string_lossy().replace('\\', "/"),
                    module_engine_project::hash_file(&path).unwrap(),
                );
            }
        }
    }
    let mut out = BTreeMap::new();
    visit(root, root, &mut out);
    json!(out)
}
fn state(editor: &Editor) -> Value {
    json!({
        "files_excluding_declared_cache_namespaces":files(&editor.project_asset_root()),
        "document": editor.document,
        "path": editor.path,
        "history_cursor": editor.history.cursor(),
        "history": editor.history.entries().iter().map(|entry| json!({"id":entry.id,"label":entry.label,"document":entry.document})).collect::<Vec<_>>(),
        "recent": editor.workflow.recent.paths,
        "recent_file":editor.workflow.recent_path.as_ref().map(|p|fs::read(p).map_err(|e|e.to_string())),
        "saved": editor.workflow.saved,
        "json_draft":editor.json_draft, "json_dirty":editor.json_dirty,
        "can_author_engine": editor.can_author_engine(),
        "profile": format!("{:?}",editor.distribution.as_ref().unwrap().profile),
        "package_root": editor.distribution.as_ref().unwrap().package_root,
        "drafts": editor.assets.diagnostic_material_drafts(),
        "node_drafts":editor.node_drafts.diagnostic_snapshot(),
        "registered_tool_state":editor.v050_tool_state(),
        "gameplay_drafts":editor.game_workbench.diagnostic_pending_snapshot(),
        "project_sha256": module_engine_project::hash_file(Path::new(&editor.path)).unwrap(),
    })
}
impl Editor {
    pub(crate) fn v050_observe_startup(&mut self, phase: &str) {
        let Some(mut capture) = self.workflow.v050.take() else {
            return;
        };
        if !capture.done {
            let flags = json!({"json":self.json_dirty,"material":self.assets.has_material_drafts(),"module_tool":self.has_non_material_tool_drafts(),"node":self.node_drafts.has_pending(),"inspector":self.game_workbench.has_inspector_drafts(),"gameplay":self.game_workbench.has_graph_draft(),"document_differs_saved":self.document!=self.workflow.saved,"engine_permission":self.can_author_engine(),"custom_permission_prompt":self.workflow.review_custom_permission,"playing":self.playing});
            if capture.startup_flags.as_ref() != Some(&flags) {
                capture
                    .startup
                    .push(json!({"phase":phase,"flags":flags,"state":state(self)}));
                capture.startup_flags = Some(flags);
                let path =
                    PathBuf::from(std::env::var_os("MODULE_ENGINE_UI_SCREENSHOT_TO").unwrap())
                        .with_extension("startup.json");
                fs::write(path,serde_json::to_vec_pretty(&json!({"scenario":capture.scenario,"observations":capture.startup,"scope":"Diagnostic state only; no implicit Save, Apply, Discard or permission elevation"})).unwrap()).unwrap();
            }
        }
        self.workflow.v050 = Some(capture);
    }
    pub(super) fn v050_tick(&mut self, ctx: &egui::Context) {
        self.v050_observe_startup("workflow-frame-before-actions");
        let Some(mut capture) = self.workflow.v050.take() else {
            return;
        };
        if capture.done {
            self.workflow.v050 = Some(capture);
            return;
        }
        if self.workflow.job.is_some() {
            self.workflow.v050 = Some(capture);
            return;
        }
        capture.frames += 1;
        if capture.frames < 4 {
            self.workflow.v050 = Some(capture);
            return;
        }
        if capture.stage == 0 {
            if self.workflow.review_custom_permission {
                eprintln!(
                    "V050 explicit Team Custom permission choice: Deny (no compilation authorized)"
                );
                self.finish_custom_permission(crate::team_custom_consent::Choice::Deny);
            }
            assert!(!self.has_unsaved_work());
            let target = std::env::var_os("MODULE_ENGINE_V050_TARGET")
                .map(|p| PathBuf::from(p).canonicalize().unwrap());
            if matches!(
                capture.scenario.as_str(),
                "cancel-open" | "picker-cancel" | "save-failure"
            ) {
                self.document.name.push_str(" V050 unsaved edit");
                self.changed(false);
                self.flush_history();
            }
            if capture.scenario == "hidden-json-cancel" {
                let mut draft = self.document.clone();
                draft.name.push_str(" hidden JSON draft");
                self.json_draft = serde_json::to_string_pretty(&draft).unwrap();
                self.json_dirty = true;
                self.reveal_editor(EditorType::ProjectSettings);
            }
            if capture.scenario == "recent-other" || capture.scenario.ends_with("-recent") {
                // Prepare real persisted Recent by successful ordinary opens,
                // before creating pending stores or taking the before snapshot.
                let original = PathBuf::from(&self.path);
                let original_document = self.document.clone();
                assert!(self.load_workflow(target.clone().expect("Recent target")));
                if self.workflow.review_custom_permission {
                    self.finish_custom_permission(crate::team_custom_consent::Choice::Deny);
                }
                assert!(self.load_workflow(original));
                if self.workflow.review_custom_permission {
                    self.finish_custom_permission(crate::team_custom_consent::Choice::Deny);
                }
                assert_eq!(self.document, original_document);
                let persisted: RecentProjects = serde_json::from_slice(
                    &fs::read(self.workflow.recent_path.as_ref().unwrap()).unwrap(),
                )
                .unwrap();
                assert_eq!(persisted.paths, self.workflow.recent.paths);
            }

            if capture.scenario.starts_with("hidden-inspector-")
                || capture.scenario.starts_with("hidden-gameplay-")
            {
                let kind = if capture.scenario.starts_with("hidden-inspector-") {
                    "inspector"
                } else {
                    "gameplay"
                };
                self.game_workbench.diagnostic_pending(&self.document, kind);
                self.reveal_editor(EditorType::ProjectSettings);
            }
            if capture.scenario.starts_with("hidden-tool-") {
                let node = self.document.root.nodes.first().unwrap();
                self.node_drafts.update(
                    vec![node.id.clone()],
                    &node.module,
                    &node.params,
                    "{\"v050_pending\":0.731}".into(),
                );
                assert!(self.has_non_material_tool_drafts());
                self.reveal_editor(EditorType::ProjectSettings);
            }
            if capture.scenario.starts_with("hidden-") {
                for layout in [&mut self.engine_layout, &mut self.project_layout] {
                    let hidden: Vec<_> = layout
                        .panes()
                        .into_iter()
                        .filter(|(_, kind)| {
                            matches!(
                                kind,
                                EditorType::Inspector
                                    | EditorType::GameSystems
                                    | EditorType::ModuleGraph
                                    | EditorType::ProjectFile
                            )
                        })
                        .map(|(id, _)| id)
                        .collect();
                    for id in hidden {
                        assert!(layout.close(id));
                    }
                    assert!(!layout.panes().into_iter().any(|(_, kind)| matches!(
                        kind,
                        EditorType::Inspector
                            | EditorType::GameSystems
                            | EditorType::ModuleGraph
                            | EditorType::ProjectFile
                    )));
                }
            }
            capture.before = state(self);
            match capture.scenario.as_str() {
                "cancel-open" | "hidden-json-cancel" => {
                    self.request_action(Action::OpenPath(target.expect("Open target")), ctx)
                }
                "open-other" => {
                    self.request_action(Action::OpenPath(target.expect("Open target")), ctx)
                }
                "recent-other" => {
                    // Same selected-path branch as the File > Recent menu.
                    let target = target.as_ref().unwrap();
                    let path = self
                        .workflow
                        .recent
                        .paths
                        .iter()
                        .find(|p| same_path(p, target))
                        .expect("Persisted target in Recent")
                        .clone();
                    self.request_action(Action::OpenPath(path), ctx);
                }
                "open-failure" => self.request_action(
                    Action::OpenPath(self.project_asset_root().join("v050-absent.json")),
                    ctx,
                ),
                "picker-cancel" => self.complete_dialog(DialogPurpose::SaveAs, None, ctx),
                "save-failure" => {
                    let blocked = crate::ui_capture::diagnostic_personal_root()
                        .unwrap()
                        .unwrap()
                        .join("v050-blocked.json");
                    fs::create_dir(&blocked).unwrap();
                    self.complete_dialog(DialogPurpose::SaveAs, Some(blocked), ctx);
                }
                "discovery" | "startup-only" => {}
                other if other.starts_with("hidden-") => {
                    if other.ends_with("-failure") {
                        self.dispatch_command(Command::Save, ctx);
                    } else {
                        let path = if other.ends_with("-recent") {
                            self.workflow
                                .recent
                                .paths
                                .iter()
                                .find(|p| same_path(p, target.as_ref().unwrap()))
                                .expect("Persisted target in Recent")
                                .clone()
                        } else {
                            target.expect("Open target")
                        };
                        self.request_action(Action::OpenPath(path), ctx);
                    }
                }
                other => panic!("Unknown V050 scenario {other}"),
            }
            capture.stage = 1;
            capture.frames = 0;
        } else {
            if matches!(
                capture.scenario.as_str(),
                "cancel-open" | "hidden-json-cancel"
            ) {
                assert!(self.workflow.guard.is_some());
                self.resolve_guard(2, ctx);
            }
            if capture.scenario.starts_with("hidden-") && capture.scenario != "hidden-json-cancel" {
                if capture.scenario.ends_with("-failure") {
                    assert!(self.workflow.show_report);
                } else {
                    assert!(self.workflow.guard.is_some());
                    self.resolve_guard(2, ctx);
                }
            }
            let after = state(self);
            if capture.scenario.starts_with("hidden-") {
                assert_eq!(capture.before, after, "Hidden pending values changed");
            }
            match capture.scenario.as_str() {
                "cancel-open" | "hidden-json-cancel" | "picker-cancel" | "open-failure"
                | "save-failure" => {
                    assert_eq!(
                        capture.before, after,
                        "Rejected/canceled operation changed document, path, history, Recent, saved state or project bytes"
                    );
                    if matches!(capture.scenario.as_str(), "open-failure" | "save-failure") {
                        assert!(self.workflow.show_report);
                    }
                }
                "open-other" | "recent-other" => {
                    let target =
                        PathBuf::from(std::env::var_os("MODULE_ENGINE_V050_TARGET").unwrap())
                            .canonicalize()
                            .unwrap();
                    assert!(same_path(
                        &PathBuf::from(&self.path).canonicalize().unwrap(),
                        &target
                    ));
                    assert_eq!(self.document, project::open(&target).unwrap());
                    assert!(same_path(&self.workflow.recent.paths[0], &target));
                    assert_eq!(self.workflow.saved, self.document);
                }
                "discovery" | "startup-only" => {}
                other if other.starts_with("hidden-") => {}
                _ => unreachable!(),
            }
            if self.workflow.review_custom_permission {
                eprintln!("V050 explicit Team Custom permission choice after Open: Deny");
                self.finish_custom_permission(crate::team_custom_consent::Choice::Deny);
            }
            let expected = std::env::var("MODULE_ENGINE_V050_EXPECT_ENGINE").unwrap();
            assert_eq!(self.can_author_engine(), expected == "true");
            let editors = self.available_editors();
            assert_eq!(
                editors
                    .iter()
                    .any(|d| d.editor == EditorType::EngineOverview),
                self.can_author_engine()
            );
            assert!(
                editors
                    .iter()
                    .any(|d| d.editor == EditorType::ProjectSettings)
            );
            let details = self.v050_discovery();
            let output = PathBuf::from(std::env::var_os("MODULE_ENGINE_UI_SCREENSHOT_TO").unwrap())
                .with_extension("json");
            fs::write(output,serde_json::to_vec_pretty(&json!({
                "schema_version":1,"passed":true,"case":capture.scenario,"process_id":std::process::id(),
                "scope":"Real native window; production command/guard handlers and controlled picker completions. No OS picker interaction or unfamiliar-user acceptance claimed.",
                "before":capture.before,"after":after,"guard":self.workflow.guard.is_some(),"report":self.workflow.report,
                "visible_editors":editors.into_iter().map(|d|d.label).collect::<Vec<_>>(),"discovery":details,
            })).unwrap()).unwrap();
            eprintln!("V050 {} PASS", capture.scenario);
            capture.done = true;
        }
        self.workflow.v050 = Some(capture);
    }
}
