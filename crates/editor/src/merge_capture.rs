//! Verification-only driver for the real native History/Merge panel.
//! Pointer and shortcut events are scoped to this Editor's egui input stream.
use super::*;

#[derive(Default, PartialEq)]
enum Phase {
    #[default]
    Init,
    Prepare,
    Transition,
    RepeatPrepare,
    AfterRepeat,
    Resolve,
    ResolvedLayout,
    Apply,
    Observe,
    Undo,
    ObserveUndo,
    Done,
}
#[derive(Default)]
pub(super) struct MergeCapture {
    pub prepare: Option<egui::Rect>,
    pub apply: Option<egui::Rect>,
    pub take_other: Option<egui::Rect>,
    phase: Phase,
    scenario: String,
    folder: PathBuf,
    before: Option<GraphDocument>,
    disk: Vec<u8>,
    history: (usize, usize),
    revision: u64,
    report: serde_json::Value,
}
impl MergeCapture {
    pub fn done(&self) -> bool {
        std::env::var_os("MODULE_ENGINE_MERGE_PROBE").is_none() || self.phase == Phase::Done
    }
    fn click(input: &mut egui::RawInput, rect: egui::Rect) {
        input.focused = true;
        let pos = rect.center();
        input.events.extend([
            egui::Event::PointerMoved(pos),
            egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed: true,
                modifiers: egui::Modifiers::NONE,
            },
            egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: egui::Modifiers::NONE,
            },
        ]);
        eprintln!("Merge diagnostic: native pointer click at {pos:?}");
    }
    fn remember(&mut self, editor: &Editor) -> Result<(), String> {
        self.before = Some(editor.document.clone());
        self.history = (editor.history.cursor(), editor.history.entries().len());
        self.revision = editor.document_revision;
        self.disk = std::fs::read(&editor.path).map_err(|e| e.to_string())?;
        self.write_document("before-apply.json", &editor.document)
    }
    fn write_document(&self, file: &str, document: &GraphDocument) -> Result<(), String> {
        std::fs::write(
            self.folder.join(file),
            serde_json::to_vec_pretty(document).map_err(|e| e.to_string())?,
        )
        .map_err(|e| e.to_string())
    }
    fn write_report(&self) -> Result<(), String> {
        std::fs::write(
            self.folder.join("report.json"),
            serde_json::to_vec_pretty(&self.report).map_err(|e| e.to_string())?,
        )
        .map_err(|e| e.to_string())
    }
    fn input(&mut self, editor: &mut Editor, input: &mut egui::RawInput) -> Result<(), String> {
        match self.phase {
            Phase::Init => {
                self.scenario =
                    std::env::var("MODULE_ENGINE_MERGE_PROBE").map_err(|e| e.to_string())?;
                self.folder = PathBuf::from(
                    std::env::var_os("MODULE_ENGINE_MERGE_EVIDENCE")
                        .ok_or("probe output missing")?,
                );
                if crate::ui_capture::diagnostic_personal_root()?.is_none() {
                    return Err("isolated personal root required".into());
                }
                editor.merge_base = self.folder.join("base.json").to_string_lossy().into_owned();
                editor.merge_theirs = self
                    .folder
                    .join("theirs.json")
                    .to_string_lossy()
                    .into_owned();
                editor.show_verification_view("history")?;
                self.phase = Phase::Prepare;
            }
            Phase::Prepare => {
                if let Some(rect) = self.prepare {
                    Self::click(input, rect);
                    eprintln!("Merge diagnostic: Prepare merge");
                    self.phase = Phase::Transition;
                }
            }
            Phase::Transition => {
                if editor.merge_result.is_none() {
                    return Err(format!("Prepare did not produce result: {}", editor.status));
                }
                eprintln!(
                    "Merge diagnostic: prepared revision {} path {}",
                    editor.document_revision, editor.path
                );
                match self.scenario.as_str() {
                    "edit" => {
                        editor.document.name = "A edited after Prepare".into();
                        editor.changed(false);
                    }
                    "open" => {
                        if !editor.load_workflow(self.folder.join("b.json")) {
                            return Err(editor.status.clone());
                        }
                        if editor.document.name != "B compatible copy" {
                            return Err("B was not opened".into());
                        }
                        editor.show_verification_view("history")?;
                        self.apply = None;
                    }
                    "save-as" => {
                        // Same publication service and successful load callback as Save As.
                        // The OS picker itself is outside this automated scenario.
                        let destination = self
                            .folder
                            .with_file_name("save-as-copy")
                            .join("project.json");
                        let saved = crate::workspace_files::save_as(
                            Path::new(&editor.path),
                            &destination,
                            &editor.document,
                            editor.distribution.as_ref().ok_or("no distribution")?,
                        )?;
                        if !editor.load_workflow(saved.path) {
                            return Err(editor.status.clone());
                        }
                        editor.show_verification_view("history")?;
                        self.apply = None;
                    }
                    "failed-open" => {
                        if editor.load_workflow(self.folder.join("missing.json")) {
                            return Err("missing Open succeeded".into());
                        }
                    }
                    "failed-prepare" => {
                        editor.merge_theirs = self
                            .folder
                            .join("missing.json")
                            .to_string_lossy()
                            .into_owned();
                        self.phase = Phase::RepeatPrepare;
                        return Ok(());
                    }
                    "conflict" => {
                        self.remember(editor)?;
                        self.phase = Phase::Resolve;
                        return Ok(());
                    }
                    _ => return Err("Unknown Merge probe scenario".into()),
                }
                // Leave an authored edit pending: stale Apply must not even flush it.
                self.remember(editor)?;
                self.phase = Phase::Apply;
            }
            Phase::RepeatPrepare => {
                if let Some(rect) = self.prepare {
                    Self::click(input, rect);
                    eprintln!("Merge diagnostic: repeat Prepare with missing input");
                    self.phase = Phase::AfterRepeat;
                }
            }
            Phase::AfterRepeat => {
                self.remember(editor)?;
                self.phase = Phase::Apply;
            }
            Phase::Resolve => {
                if let Some(rect) = self.take_other {
                    Self::click(input, rect);
                    eprintln!("Merge diagnostic: Take other conflict choice");
                    self.phase = Phase::ResolvedLayout;
                }
            }
            Phase::ResolvedLayout => {
                // resolve() removes a row after that frame's layout. Let the next
                // real UI pass publish the moved Apply button before clicking it.
                self.apply = None;
                self.phase = Phase::Apply;
            }
            Phase::Apply => {
                if let Some(rect) = self.apply {
                    Self::click(input, rect);
                    eprintln!("Merge diagnostic: Apply merged project");
                    self.phase = Phase::Observe;
                }
            }
            Phase::Observe => {
                self.write_document("after-apply.json", &editor.document)?;
                self.report = serde_json::json!({
                    "scenario": self.scenario,
                    "method": "native egui Prepare/Apply/Take other pointer events; production changed/load_workflow/SaveAs callbacks; Undo keyboard shortcut; OS pickers not automated",
                    "document_preserved": self.before.as_ref() == Some(&editor.document),
                    "history_preserved": self.history == (editor.history.cursor(), editor.history.entries().len()),
                    "disk_preserved": self.disk == std::fs::read(&editor.path).map_err(|e|e.to_string())?,
                    "before_revision": self.revision, "after_revision": editor.document_revision,
                    "status": editor.status, "path": editor.path, "name": editor.document.name,
                    "prepared_result_present": editor.merge_result.is_some(),
                });
                eprintln!("Merge diagnostic result: {}", self.report);
                self.write_report()?;
                self.phase = if self.scenario == "conflict" {
                    Phase::Undo
                } else {
                    Phase::Done
                };
            }
            Phase::Undo => {
                let modifiers = egui::Modifiers {
                    ctrl: true,
                    command: true,
                    ..Default::default()
                };
                input.focused = true;
                input.events.push(egui::Event::ModifiersChanged(modifiers));
                for pressed in [true, false] {
                    input.events.push(egui::Event::Key {
                        key: egui::Key::Z,
                        physical_key: None,
                        pressed,
                        repeat: false,
                        modifiers,
                    });
                }
                eprintln!("Merge diagnostic: native Ctrl+Z");
                self.phase = Phase::ObserveUndo;
            }
            Phase::ObserveUndo => {
                input
                    .events
                    .push(egui::Event::ModifiersChanged(egui::Modifiers::NONE));
                self.report["undo_restored_ours"] =
                    serde_json::json!(self.before.as_ref() == Some(&editor.document));
                self.write_document("after-undo.json", &editor.document)?;
                self.write_report()?;
                self.phase = Phase::Done;
            }
            Phase::Done => {}
        }
        Ok(())
    }
}
impl Editor {
    pub(super) fn merge_capture_input(&mut self, input: &mut egui::RawInput) {
        if std::env::var_os("MODULE_ENGINE_MERGE_PROBE").is_none() {
            return;
        }
        let mut capture = std::mem::take(&mut self.merge_capture);
        let result = capture.input(self, input);
        self.merge_capture = capture;
        result.expect("native Merge diagnostic failed");
    }
}
