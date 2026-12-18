//! Verification-only. Drive the visible Engine Overview controls inside this
//! Editor's native input stream. No system mouse events, Save or changes to Play.
use super::{Editor, egui};
use serde_json::{Value, json};
use std::{fs, path::PathBuf};

#[derive(Default)]
pub(super) struct CompositionCapture {
    step: usize,
    target: Option<egui::Rect>,
    clicked: Option<&'static str>,
    observations: Vec<Value>,
    settle: u8,
    finished: bool,
}

impl CompositionCapture {
    pub(super) fn done(&self) -> bool {
        self.finished || std::env::var_os("MODULE_ENGINE_V052_CASE").is_none()
    }

    fn button(&self) -> &'static str {
        match self.step {
            0 | 2 => "remove",
            1 => "cancel",
            3 => "apply",
            4 => "add",
            _ => "remove",
        }
    }

    pub(super) fn control(&mut self, name: &'static str, response: &egui::Response) {
        if self.done() {
            return;
        }
        if response.clicked() {
            self.clicked = Some(name);
        }
        if name != self.button() || !response.enabled() || response.ctx.will_discard() {
            return;
        }
        if response.interact_rect.contains(response.rect.center()) {
            self.target = Some(response.rect);
        } else {
            response.scroll_to_me(Some(egui::Align::Center));
        }
    }

    fn input(&mut self, editor: &Editor, input: &mut egui::RawInput) -> Result<(), String> {
        if !editor.v050_completed() || self.done() {
            return Ok(());
        }
        let case = std::env::var("MODULE_ENGINE_V052_CASE").map_err(|e| e.to_string())?;
        if !matches!(case.as_str(), "blocked" | "released")
            || std::env::var("MODULE_ENGINE_V050_CAPABILITY").as_deref() != Ok("ARPG sound events")
            || crate::ui_capture::diagnostic_personal_root()?.is_none()
            || !editor.can_author_engine()
        {
            return Err("Expected isolated Full audio composition check".into());
        }
        let output =
            PathBuf::from(std::env::var_os("MODULE_ENGINE_UI_SCREENSHOT_TO").ok_or("No output")?)
                .with_extension("composition.json");
        // Wait for stable geometry after each change before another click.
        let target = self.target.take();
        if self.settle < 3 {
            self.settle += 1;
            return Ok(());
        }
        let blocked = case == "blocked" && self.step == 1;
        if !blocked && target.is_none() {
            let state = editor.composition_state();
            if let Some(error) = state["error"].as_str() {
                return Err(format!(
                    "Unexpected composition rejection at step {}: {error}",
                    self.step
                ));
            }
            return Ok(());
        }
        let stage = [
            "original",
            "prepared",
            "cancelled",
            "prepared-again",
            "applied",
            "undone",
        ][self.step];
        self.observations.push(json!({
            "stage": if blocked {"blocked"} else {stage},
            "state":editor.composition_state(),
            "clicked":self.clicked.take(),
            "document":editor.document,
            "project":editor.path,
            "sha256":module_engine_project::hash_file(std::path::Path::new(&editor.path))?,
            "cursor":editor.history.cursor(),
            "entries":editor.history.entries().len(),
            "process_id":std::process::id(),
        }));
        fs::write(
            &output,
            serde_json::to_vec_pretty(&self.observations).map_err(|e| e.to_string())?,
        )
        .map_err(|e| e.to_string())?;
        if blocked || self.step == 5 {
            self.finished = true;
            return Ok(());
        }
        input.focused = true;
        if self.step == 4 {
            let modifiers = egui::Modifiers {
                ctrl: true,
                command: true,
                ..Default::default()
            };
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
        } else {
            let pos = target.ok_or("Missing visible button")?.center();
            input.events.push(egui::Event::PointerMoved(pos));
            for pressed in [true, false] {
                input.events.push(egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: egui::Modifiers::NONE,
                });
            }
        }
        eprintln!(
            "V052: {case} {stage} completed, sending {}",
            if self.step == 4 {
                "Undo"
            } else {
                self.button()
            }
        );
        self.step += 1;
        self.settle = 0;
        Ok(())
    }
}

impl Editor {
    pub(super) fn composition_capture_input(&mut self, input: &mut egui::RawInput) {
        if !self.composition_capture.done() {
            let mut capture = std::mem::take(&mut self.composition_capture);
            let result = capture.input(self, input);
            self.composition_capture = capture;
            result.expect("Native composition diagnostic");
        }
    }
}
