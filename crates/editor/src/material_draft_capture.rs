//! Verification-only callbacks exercised inside the real native Editor window.
//! Both material values are changed through the ordinary DragValue pointer stream.
//! Project commands and controlled picker outcomes use the normal handlers; they
//! are explicitly not claims of OS picker interaction.
use super::*;
use module_engine_project::hash_file;
use serde_json::json;

pub(super) struct MaterialMatrix {
    pub(super) stage: u8,
    scenario: String,
    frames: u8,
    pane: Option<(String, u64)>,
    first: String,
    second: String,
    first_value: f64,
    second_value: f64,
    document: Option<GraphDocument>,
    drafts: serde_json::Value,
    tree: serde_json::Value,
    path: String,
    files: Vec<(PathBuf, String)>,
}
impl MaterialMatrix {
    pub(super) fn from_env() -> Option<Self> {
        std::env::var_os("MODULE_ENGINE_UI_SCREENSHOT_TO")?;
        crate::ui_capture::diagnostic_personal_root()
            .ok()
            .flatten()?;
        let mode = std::env::var("MODULE_ENGINE_CAPTURE_MATERIAL").ok()?;
        let scenario = mode.strip_prefix("matrix-")?.to_owned();
        Some(Self {
            stage: 0,
            scenario,
            frames: 0,
            pane: None,
            first: String::new(),
            second: String::new(),
            first_value: 0.,
            second_value: 0.,
            document: None,
            drafts: serde_json::Value::Null,
            tree: serde_json::Value::Null,
            path: String::new(),
            files: Vec::new(),
        })
    }
    fn assert_files(&self) {
        for (path, expected) in &self.files {
            assert_eq!(
                &hash_file(path).unwrap(),
                expected,
                "{} changed unexpectedly",
                path.display()
            );
        }
    }
    fn finish(&mut self, editor: &Editor) {
        let tree = super::v050_capture::files(&editor.project_asset_root());
        if self.scenario != "apply-success" {
            assert_eq!(
                tree, self.tree,
                "Unexpected authored/binding/history/file delta"
            );
        } else {
            for (path, sha) in self.tree.as_object().unwrap() {
                if path == "project.json"
                    || path == "project.json.module-engine-project.json"
                    || path == "assets/Helmet surface.material"
                    || path.starts_with(".asset-history/")
                {
                    continue;
                }
                assert_eq!(tree.get(path), Some(sha), "Unrelated Apply file changed");
            }
            for path in tree.as_object().unwrap().keys() {
                assert!(
                    self.tree.get(path).is_some() || path.starts_with(".asset-history/"),
                    "Unexpected new Apply file {path}"
                );
            }
        }
        let retained = editor.assets.diagnostic_material_drafts();
        match self.scenario.as_str() {
            "apply-success" | "apply-discard" => {
                let expected: Vec<_> = self
                    .drafts
                    .as_array()
                    .unwrap()
                    .iter()
                    .filter(|d| d["id"] != self.first)
                    .cloned()
                    .collect();
                assert_eq!(
                    retained,
                    json!(expected),
                    "Second material draft value changed"
                );
            }
            "open-failure" | "write-failure" | "picker-cancel" => {
                assert_eq!(retained, json!([]), "Explicit Discard left a draft")
            }
            _ => assert_eq!(retained, self.drafts, "Retained material content changed"),
        }
        let screenshot = PathBuf::from(std::env::var_os("MODULE_ENGINE_UI_SCREENSHOT_TO").unwrap());
        let report = json!({"passed":true,"scenario":self.scenario,"files_before":self.tree,"files_after":tree,"excluded_cache_namespaces":[".work",".user"],"applied_id":self.first,"drafts_before":self.drafts,"drafts_after":retained,"scope":"Real Release native Editor window. Both DragValues receive egui pointer events; selection, command, guard and picker outcomes use ordinary callbacks. Native close uses a real viewport Close request. No OS picker selection is claimed.","first_draft":self.first_value,"second_draft":self.second_value,"remaining_drafts":editor.assets.material_draft_labels(),"guard":editor.workflow.guard.is_some(),"operation_report":editor.workflow.report,"project_path":editor.path,"input_files":self.files,"current_document_equal":self.document.as_ref()==Some(&editor.document)});
        fs::write(
            screenshot.with_extension("json"),
            serde_json::to_vec_pretty(&report).unwrap(),
        )
        .unwrap();
        eprintln!(
            "Material matrix {}: PASS; drafts={}; guard={}",
            self.scenario,
            editor.assets.material_draft_labels().len(),
            editor.workflow.guard.is_some()
        );
        self.stage = 9;
    }
}
impl Editor {
    pub(super) fn material_matrix_done(&self) -> bool {
        self.workflow
            .material_matrix
            .as_ref()
            .is_none_or(|matrix| matrix.stage == 9)
    }
    pub(super) fn material_matrix_tick(&mut self, ctx: &egui::Context) {
        let Some(mut matrix) = self.workflow.material_matrix.take() else {
            return;
        };
        match matrix.stage {
            0 => {
                eprintln!(
                    "Material matrix {}: create second material using normal asset transaction",
                    matrix.scenario
                );
                self.request_asset_action(
                    BrowserAction::NewMaterial {
                        path: "assets/Other surface.material".into(),
                    },
                    ctx,
                );
                matrix.stage = 1;
            }
            1 if self.workflow.job.is_none() => {
                assert!(!self.workflow.show_report, "{}", self.workflow.report);
                let manifest = AssetManifest::from_value(&self.document.asset_manifest).unwrap();
                matrix.first = manifest
                    .assets
                    .iter()
                    .find(|(_, e)| e.path == "assets/Helmet surface.material")
                    .unwrap()
                    .0
                    .clone();
                let (id, entry) = manifest
                    .assets
                    .iter()
                    .find(|(_, e)| e.path == "assets/Other surface.material")
                    .unwrap();
                matrix.second = id.clone();
                let mut bytes =
                    serde_json::to_vec_pretty(&json!({"schema_version":1,"roughness":0.35}))
                        .unwrap();
                bytes.push(b'\n');
                self.request_asset_action(
                    BrowserAction::SaveMaterial {
                        id: id.clone(),
                        expected_hash: entry.sha256.clone(),
                        bytes,
                    },
                    ctx,
                );
                matrix.stage = 2;
            }
            2 if self.workflow.job.is_none() => {
                assert!(!self.workflow.show_report, "{}", self.workflow.report);
                assert!(!self.has_unsaved_work());
                matrix.stage = 3;
                self.workflow.capture_material = Some(MaterialCapture::Tile);
            }
            5 => {
                // A real idle frame is required while the guard owns an Apply request.
                matrix.frames += 1;
                if matrix.frames >= 3 {
                    self.finish_material_matrix_command(&mut matrix, ctx);
                }
            }
            6 if self.workflow.job.is_none() => {
                match matrix.scenario.as_str() {
                    "apply-success" => {
                        assert!(!self.workflow.show_report, "{}", self.workflow.report);
                        assert_eq!(self.assets.material_draft_labels().len(), 1);
                        let value: serde_json::Value =
                            serde_json::from_slice(&fs::read(&matrix.files[1].0).unwrap()).unwrap();
                        assert_eq!(value["roughness"].as_f64(), Some(matrix.first_value));
                        assert_eq!(hash_file(&matrix.files[2].0).unwrap(), matrix.files[2].1);
                    }
                    "apply-failure" => {
                        assert!(self.workflow.show_report);
                        assert_eq!(self.assets.material_draft_labels().len(), 2);
                        matrix.assert_files();
                        assert_eq!(matrix.document.as_ref(), Some(&self.document));
                    }
                    "write-failure" => {
                        assert!(self.workflow.show_report);
                        matrix.assert_files();
                        assert_eq!(matrix.document.as_ref(), Some(&self.document));
                        assert_eq!(self.path, matrix.path);
                    }
                    _ => unreachable!(),
                }
                matrix.finish(self);
            }
            _ => {}
        }
        self.workflow.material_matrix = Some(matrix);
    }
    pub(super) fn material_matrix_edited(&mut self, ctx: &egui::Context, value: f64) -> bool {
        let Some(mut matrix) = self.workflow.material_matrix.take() else {
            return false;
        };
        match matrix.stage {
            3 => {
                matrix.first_value = value;
                let pane = self
                    .assets
                    .capture_material_pane()
                    .expect("visible material pane");
                eprintln!(
                    "Material matrix: first real DragValue={value}; select second with ordinary Assets selection callback"
                );
                self.assets.reveal_source(
                    pane.clone(),
                    &matrix.second,
                    "assets/Other surface.material",
                );
                matrix.pane = Some(pane);
                matrix.stage = 4;
                self.workflow.capture_material = Some(MaterialCapture::Opened);
            }
            4 => {
                matrix.second_value = value;
                assert_eq!(self.assets.material_draft_labels().len(), 2);
                matrix.tree = super::v050_capture::files(&self.project_asset_root());
                matrix.drafts = self.assets.diagnostic_material_drafts();
                matrix.document = Some(self.document.clone());
                matrix.path = self.path.clone();
                matrix.files = [
                    PathBuf::from(&self.path),
                    self.project_asset_root()
                        .join("assets/Helmet surface.material"),
                    self.project_asset_root()
                        .join("assets/Other surface.material"),
                ]
                .into_iter()
                .map(|p| {
                    let h = hash_file(&p).unwrap();
                    (p, h)
                })
                .collect();
                eprintln!(
                    "Material matrix: second real DragValue={value}; two unsaved material drafts retained"
                );
                match matrix.scenario.as_str() {
                    "open-cancel" | "recent" => {
                        self.request_action(Action::OpenPath(PathBuf::from(&self.path)), ctx)
                    }
                    "hidden-open" => {
                        assert!(self.project_layout.close(matrix.pane.as_ref().unwrap().1));
                        self.request_action(Action::OpenPath(PathBuf::from(&self.path)), ctx);
                    }
                    "new" => self.dispatch_command(Command::NewEmpty, ctx),
                    "close" => ctx.send_viewport_cmd(egui::ViewportCommand::Close),
                    "save-as" => self.dispatch_command(Command::SaveAs, ctx),
                    "apply-cancel" | "apply-success" | "apply-discard" => {
                        self.document.name.push_str(" authored edit");
                        self.changed(false);
                        let action = self
                            .assets
                            .capture_apply_material(matrix.pane.as_ref().unwrap(), &matrix.first);
                        self.request_asset_action(action, ctx);
                        assert!(self.applying_material());
                    }
                    "apply-failure" => {
                        let mut action = self
                            .assets
                            .capture_apply_material(matrix.pane.as_ref().unwrap(), &matrix.first);
                        if let BrowserAction::SaveMaterial { expected_hash, .. } = &mut action {
                            *expected_hash = "deliberately-stale-source".into();
                        }
                        self.request_asset_action(action, ctx);
                    }
                    "open-failure" | "write-failure" | "picker-cancel" => {}
                    _ => panic!("Unknown material matrix scenario {}", matrix.scenario),
                }
                matrix.stage = 5;
                self.workflow.capture_material = Some(MaterialCapture::Transitioned);
            }
            _ => panic!("Unexpected material edit stage {}", matrix.stage),
        }
        self.workflow.material_matrix = Some(matrix);
        true
    }
    fn finish_material_matrix_command(&mut self, matrix: &mut MaterialMatrix, ctx: &egui::Context) {
        match matrix.scenario.as_str() {
            "open-cancel" | "apply-cancel" => {
                assert!(self.workflow.guard.is_some());
                self.resolve_guard(2, ctx);
                assert_eq!(self.assets.material_draft_labels().len(), 2);
                matrix.assert_files();
                matrix.finish(self);
            }
            "recent" | "hidden-open" | "new" | "close" => {
                assert!(self.workflow.guard.is_some());
                assert_eq!(self.assets.material_draft_labels().len(), 2);
                assert!(!self.workflow.allow_close);
                matrix.assert_files();
                matrix.finish(self);
            }
            "save-as" => {
                assert!(self.workflow.show_report);
                assert!(self.workflow.job.is_none());
                assert_eq!(self.assets.material_draft_labels().len(), 2);
                matrix.assert_files();
                matrix.finish(self);
            }
            "apply-discard" => {
                assert!(self.applying_material());
                self.discard_material_draft(&(matrix.pane.clone().unwrap(), matrix.first.clone()));
                assert!(self.workflow.guard.is_none());
                assert_eq!(self.assets.material_draft_labels().len(), 1);
                self.resolve_guard(0, ctx);
                assert!(self.workflow.job.is_none());
                matrix.assert_files();
                matrix.finish(self);
            }
            "apply-success" => {
                self.resolve_guard(0, ctx);
                matrix.stage = 6;
            }
            "apply-failure" => matrix.stage = 6,
            "open-failure" | "write-failure" | "picker-cancel" => {
                // Explicit discard precedes any picker completion; no draft is bypassed.
                for id in [&matrix.first, &matrix.second] {
                    self.discard_material_draft(&(matrix.pane.clone().unwrap(), id.clone()));
                }
                assert!(!self.assets.has_material_drafts());
                match matrix.scenario.as_str() {
                    "open-failure" => {
                        self.request_action(
                            Action::OpenPath(self.project_asset_root().join("missing.json")),
                            ctx,
                        );
                        assert!(self.workflow.show_report);
                    }
                    "write-failure" => {
                        let blocked = self.project_asset_root().join("blocked.json");
                        fs::create_dir(&blocked).unwrap();
                        eprintln!(
                            "Material matrix: controlled Save As picker result points at an owned directory; ordinary complete_dialog callback"
                        );
                        self.complete_dialog(DialogPurpose::SaveAs, Some(blocked), ctx);
                        matrix.stage = 6;
                        return;
                    }
                    "picker-cancel" => {
                        eprintln!(
                            "Material matrix: controlled canceled Save As picker result; ordinary complete_dialog callback"
                        );
                        self.complete_dialog(DialogPurpose::SaveAs, None, ctx);
                    }
                    _ => unreachable!(),
                }
                matrix.assert_files();
                assert_eq!(matrix.document.as_ref(), Some(&self.document));
                assert_eq!(matrix.path, self.path);
                matrix.finish(self);
            }
            _ => unreachable!(),
        }
    }
}
