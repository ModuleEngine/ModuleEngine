//! Existing unsaved-work guard presentation; the owner resolves every choice.
use super::*;
use crate::app::{editor_ui, ui_kit};

fn labels(action: &Action) -> (&'static str, &'static str) {
    match action {
        Action::Export(_) => ("Save before exporting?", "Save and export"),
        Action::Check => ("Save before checking?", "Save and check"),
        Action::Open | Action::OpenPath(_) => {
            ("Save before opening a project?", "Save and continue")
        }
        Action::New(_) => ("Save before creating a project?", "Save and continue"),
        Action::Quit => ("Save before quitting?", "Save and continue"),
        Action::Asset(_) => ("Save before changing assets?", "Save and continue"),
        Action::Scene(_) => ("Save before changing scenes?", "Save and continue"),
    }
}

/// Keep rejection and recovery messages visible. Startup and window focus
/// confirmations belong to the shell, not to the pending save decision.
fn guard_status(status: &str) -> Option<&str> {
    if status.is_empty()
        || status.starts_with("Active window: ")
        || status == "Renderer configuration applied"
    {
        None
    } else {
        Some(status)
    }
}

impl Editor {
    pub(super) fn draw_unsaved_project_dialog(&mut self, ctx: &egui::Context) {
        let Some(action) = self.workflow.guard.as_ref() else {
            return;
        };
        let (title, primary) = labels(action);
        let secondary = if matches!(action, Action::Check | Action::Export(_)) {
            "Use saved version"
        } else {
            "Don't save"
        };
        let show_secondary = !matches!(action, Action::Asset(_) | Action::Scene(_));
        let mut choice = None;
        let response = egui::Modal::new(egui::Id::new("unsaved-project"))
            .frame(ui_kit::dialog_chrome_frame()).show(ctx, |ui| {
                ui.set_width(editor_ui::DIALOG_WIDTH.min((ctx.content_rect().width() - 32.).max(160.)));
                ui_kit::dialog_heading(ui, title);
                ui_kit::dialog_body(ui, |ui| {
                    egui::ScrollArea::vertical().max_height((ctx.content_rect().height() - 180.).max(48.)).show(ui, |ui| {
                        ui.label("Save the current project before continuing?");
                        self.module_tool_draft_resolutions_ui(ui);
                        if self.game_workbench.has_graph_draft() {
                            ui.label("There is a Gameplay Systems draft. Click Cancel, apply or discard the draft in the editor, then try saving again.");
                        }
                        if let Some(message) = guard_status(&self.status) { ui.label(message); }
                    });
                });
                ui_kit::dialog_buttons(ui, |ui| {
                    if ui_kit::primary_button(ui, primary, !self.blocking_guard_tools() &&
                        !self.game_workbench.has_inspector_drafts() && !self.game_workbench.has_graph_draft()).clicked() { choice = Some(0); }
                    if show_secondary && ui.add_enabled(!self.blocking_guard_tools() &&
                        !self.game_workbench.has_inspector_drafts(), egui::Button::new(secondary)).clicked() { choice = Some(1); }
                    if ui.button("Cancel").clicked() { choice = Some(2); }
                });
            });
        if let Some(choice) = choice {
            self.resolve_guard(choice, ctx);
        } else if response.should_close() {
            self.cancel_guard();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn guard_excludes_routine_startup_but_preserves_save_errors() {
        assert_eq!(guard_status("Renderer configuration applied"), None);
        assert_eq!(guard_status("Active window: Scene (area 4)"), None);
        for line in [
            "Save failed; files restored: blocked",
            "Renderer configuration applied with warnings",
        ] {
            assert_eq!(guard_status(line), Some(line));
        }
    }

    #[test]
    fn unsaved_titles_name_the_action_and_preserve_non_export_choice_labels() {
        assert_eq!(
            labels(&Action::Export(ExportKind::Player)),
            ("Save before exporting?", "Save and export")
        );
        assert_eq!(
            labels(&Action::Quit),
            ("Save before quitting?", "Save and continue")
        );
        assert_eq!(
            labels(&Action::New(workspace_files::ProjectTemplate::Empty)),
            ("Save before creating a project?", "Save and continue")
        );
        assert_eq!(
            labels(&Action::Open),
            ("Save before opening a project?", "Save and continue")
        );
    }
}
