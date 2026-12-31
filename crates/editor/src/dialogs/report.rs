//! Operation report view; full diagnostics and resolution commands stay available.
use super::*;
use crate::app::{editor_ui, ui_kit};
impl Editor {
    pub(super) fn draw_operation_report(&mut self, ctx: &egui::Context) {
        if !self.workflow.show_report {
            return;
        }
        let response = egui::Modal::new(egui::Id::new("operation-report"))
            .frame(ui_kit::dialog_chrome_frame())
            .show(ctx, |ui| {
                ui.set_width(
                    editor_ui::DIALOG_WIDTH.min((ctx.content_rect().width() - 32.).max(160.)),
                );
                ui_kit::dialog_heading(ui, "Operation result");
                ui_kit::dialog_body(ui, |ui| {
                    egui::ScrollArea::vertical()
                        .max_height((ctx.content_rect().height() - 160.).clamp(48., 440.))
                        .show(ui, |ui| {
                            ui.add(
                                egui::Label::new(&self.workflow.report)
                                    .wrap()
                                    .selectable(true),
                            );
                        });
                    self.module_tool_draft_resolutions_ui(ui);
                });
                ui_kit::dialog_buttons(ui, |ui| ui.button("Close").clicked())
            });
        if response.inner || response.should_close() {
            self.workflow.show_report = false;
        }
    }
}
