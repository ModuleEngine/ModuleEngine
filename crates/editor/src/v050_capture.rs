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
        })
    }
}
fn state(editor: &Editor) -> Value {
    json!({
        "document": editor.document,
        "path": editor.path,
        "history_cursor": editor.history.cursor(),
        "history": editor.history.entries().iter().map(|entry| json!({"id":entry.id,"label":entry.label,"document":entry.document})).collect::<Vec<_>>(),
        "recent": editor.workflow.recent.paths,
        "saved": editor.workflow.saved,
        "json_draft":editor.json_draft, "json_dirty":editor.json_dirty,
        "can_author_engine": editor.can_author_engine(),
        "profile": format!("{:?}",editor.distribution.as_ref().unwrap().profile),
        "package_root": editor.distribution.as_ref().unwrap().package_root,
        "drafts": editor.assets.material_draft_labels(),
        "project_sha256": module_engine_project::hash_file(Path::new(&editor.path)).unwrap(),
    })
}
impl Editor {
    pub(super) fn v050_tick(&mut self, ctx: &egui::Context) {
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
            let target = std::env::var_os("MODULE_ENGINE_V050_TARGET").map(PathBuf::from);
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
            if capture.scenario == "recent-other" {
                self.workflow
                    .recent
                    .remember(target.as_deref().expect("Recent target"));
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
                    let path = self.workflow.recent.paths[0].clone();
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
                "discovery" => {}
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
            let after = state(self);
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
                    assert!(same_path(Path::new(&self.path), &target));
                    assert_eq!(self.document, project::open(&target).unwrap());
                    assert!(same_path(&self.workflow.recent.paths[0], &target));
                    assert_eq!(self.workflow.saved, self.document);
                }
                "discovery" => {}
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
                "schema_version":1,"passed":true,"case":capture.scenario,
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
