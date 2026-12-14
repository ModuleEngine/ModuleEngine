//! Verification-only input driver for the real native History/Merge panel.
//! It never sends desktop input to another application.
use super::*;

#[derive(Default)]
pub(super) struct MergeCapture {
    pub prepare: Option<egui::Rect>,
    pub apply: Option<egui::Rect>,
    stage: u8,
    before: Option<GraphDocument>,
    cursor: usize,
    enabled: bool,
}
impl MergeCapture {
    pub fn done(&self) -> bool {
        std::env::var_os("MODULE_ENGINE_MERGE_PROBE").is_none() || self.stage >= 5
    }
}
impl Editor {
    pub(super) fn merge_capture_input(&mut self, input: &mut egui::RawInput) {
        let Ok(scenario) = std::env::var("MODULE_ENGINE_MERGE_PROBE") else {
            return;
        };
        let folder =
            PathBuf::from(std::env::var_os("MODULE_ENGINE_MERGE_EVIDENCE").expect("probe output"));
        if !self.merge_capture.enabled {
            assert!(
                crate::ui_capture::diagnostic_personal_root()
                    .unwrap()
                    .is_some()
            );
            self.merge_capture.enabled = true;
            self.merge_base = folder.join("base.json").to_string_lossy().into_owned();
            self.merge_theirs = folder.join("theirs.json").to_string_lossy().into_owned();
            self.tab = Tab::History;
        }
        let target = match self.merge_capture.stage {
            0 => self.merge_capture.prepare,
            2 => self.merge_capture.apply,
            _ => None,
        };
        if let Some(rect) = target {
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
            eprintln!(
                "Merge diagnostic: native egui click {} at {pos:?}",
                if self.merge_capture.stage == 0 {
                    "Prepare merge"
                } else {
                    "Apply merged project"
                }
            );
            self.merge_capture.stage += 1;
            return;
        }
        match self.merge_capture.stage {
            1 => {
                assert!(
                    self.merge_result.is_some(),
                    "Prepare did not produce a result: {}",
                    self.status
                );
                eprintln!(
                    "Merge diagnostic: prepared revision {} path {}",
                    self.document_revision, self.path
                );
                if scenario == "edit" {
                    self.document.name = "A edited after Prepare".into();
                    self.changed(false);
                } else if scenario == "open" {
                    let next = folder.join("b.json");
                    assert!(self.load_workflow(next), "Open B failed: {}", self.status);
                    assert_eq!(self.document.name, "B compatible copy");
                    self.show_verification_view("history").expect("return to native History panel");
                    self.merge_capture.apply = None;
                } else {
                    panic!("Unknown Merge probe scenario");
                }
                self.flush_history();
                self.merge_capture.before = Some(self.document.clone());
                self.merge_capture.cursor = self.history.cursor();
                std::fs::write(
                    folder.join("before-apply.json"),
                    serde_json::to_vec_pretty(&self.document).unwrap(),
                )
                .unwrap();
                self.merge_capture.stage = 2;
            }
            3 => {
                let preserved = self.merge_capture.before.as_ref() == Some(&self.document);
                let report = serde_json::json!({
                    "scenario": scenario, "method": "real native egui Prepare/Apply pointer events; production changed/load_workflow transition",
                    "document_preserved": preserved, "history_preserved": self.merge_capture.cursor == self.history.cursor(),
                    "status": self.status, "path": self.path, "revision": self.document_revision,
                    "root_name": self.document.name,
                });
                std::fs::write(
                    folder.join("report.json"),
                    serde_json::to_vec_pretty(&report).unwrap(),
                )
                .unwrap();
                std::fs::write(
                    folder.join("after-apply.json"),
                    serde_json::to_vec_pretty(&self.document).unwrap(),
                )
                .unwrap();
                eprintln!("Merge diagnostic result: {report}");
                self.merge_capture.stage = 5;
            }
            _ => {}
        }
    }
}
