//! New Project form state only. Publication stays in the existing workflow.
use crate::app::{editor_ui, ui_kit};
use crate::{
    engine_profiles::{EngineChoice, ProfileKind},
    workspace_files::ProjectTemplate,
};
use eframe::egui;

pub(super) struct FirstScene {
    pub(super) id: ProjectTemplate,
    pub(super) label: &'static str,
    pub(super) project_name: &'static str,
}

impl FirstScene {
    pub(super) const EMPTY: Self = Self {
        id: ProjectTemplate::Empty,
        label: "Empty scene",
        project_name: crate::workspace_files::EMPTY_PROJECT_NAME,
    };
}

pub(super) struct NewProjectDialog {
    name: String,
    name_edited: bool,
    template: ProjectTemplate,
    engine: EngineChoice,
    first_frame: bool,
}

pub(super) enum Outcome {
    Cancel,
    Create {
        name: Option<String>,
        template: ProjectTemplate,
        engine: EngineChoice,
    },
}

impl NewProjectDialog {
    pub(super) fn new(template: ProjectTemplate, engine: EngineChoice) -> Self {
        Self {
            name: String::new(),
            name_edited: false,
            template,
            engine,
            first_frame: true,
        }
    }

    pub(super) fn show(
        &mut self,
        ctx: &egui::Context,
        can_select_engine: bool,
        templates: &[FirstScene],
    ) -> Option<Outcome> {
        let mut outcome = None;
        let current = templates
            .iter()
            .find(|scene| scene.id == self.template)
            .unwrap_or(&FirstScene::EMPTY);
        // Menu labels and initial document names can differ. Leave manual edits alone.
        if !self.name_edited && self.name != current.project_name {
            current.project_name.clone_into(&mut self.name);
        }
        let response = egui::Modal::new(egui::Id::new("new-project-form"))
            .frame(ui_kit::dialog_chrome_frame()).show(ctx, |ui| {
                ui.set_width(editor_ui::DIALOG_WIDTH.min((ctx.content_rect().width() - 32.).max(160.)));
                ui_kit::dialog_heading(ui, "New Project");
                ui_kit::dialog_body(ui, |ui| {
                    ui_kit::labelled_control(ui, "Name", editor_ui::FORM_LABEL_WIDTH, |ui| {
                        let field = ui.add(egui::TextEdit::singleline(&mut self.name).desired_width(ui.available_width()));
                        self.name_edited |= field.changed();
                        if self.first_frame { field.request_focus(); }
                        field
                    });
                    ui_kit::labelled_control(ui, "Template", editor_ui::FORM_LABEL_WIDTH, |ui| {
                        let label = match self.engine {
                            EngineChoice::InheritCurrent => "Current configuration",
                            EngineChoice::Selected(kind) => kind.label(),
                        };
                        egui::ComboBox::from_id_salt("new-project-engine").selected_text(label)
                            .width(ui.available_width()).wrap_mode(egui::TextWrapMode::Truncate)
                            .show_ui(ui, |ui| {
                                ui.selectable_value(&mut self.engine, EngineChoice::InheritCurrent, "Current configuration");
                                ui.add_enabled_ui(can_select_engine, |ui| {
                                    for kind in ProfileKind::installed() {
                                        ui.selectable_value(&mut self.engine, EngineChoice::Selected(kind), kind.label());
                                    }
                                });
                            }).response.on_hover_text("Engine configuration. Selecting a different source profile requires Full with checked sources.")
                    });
                    ui_kit::labelled_control(ui, "First scene", editor_ui::FORM_LABEL_WIDTH, |ui| {
                        egui::ComboBox::from_id_salt("new-project-scene").selected_text(current.label)
                            .width(ui.available_width()).wrap_mode(egui::TextWrapMode::Truncate)
                            .show_ui(ui, |ui| {
                                for scene in templates { ui.selectable_value(&mut self.template, scene.id, scene.label); }
                            }).response
                    });
                    if self.name.trim().is_empty() { ui.colored_label(editor_ui::ERROR, "Enter a project name."); }
                });
                ui_kit::dialog_buttons(ui, |ui| {
                    if ui_kit::primary_button(ui, "Create", !self.name.trim().is_empty()).clicked() {
                        outcome = Some(Outcome::Create { name: self.name_edited.then(|| self.name.trim().to_owned()), template: self.template, engine: self.engine });
                    }
                    if ui.button("Cancel").clicked() { outcome = Some(Outcome::Cancel); }
                });
            });
        self.first_frame = false;
        if response.should_close() {
            return Some(Outcome::Cancel);
        }
        outcome
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn new_project_name_follows_scene_until_the_first_manual_edit() {
        let ctx = egui::Context::default();
        editor_ui::configure(&ctx);
        let scene = FirstScene {
            id: ProjectTemplate("sample"),
            label: "Sample scene",
            project_name: "Starter project",
        };
        let id = scene.id;
        let scenes = [FirstScene::EMPTY, scene];
        let show = |dialog: &mut NewProjectDialog, events: Vec<egui::Event>| {
            let mut outcome = None;
            let output = ctx.run_ui(
                egui::RawInput {
                    events,
                    ..Default::default()
                },
                |_| {
                    outcome = dialog.show(&ctx, false, &scenes);
                },
            );
            let create = output.shapes.iter().find_map(|shape| match &shape.shape {
                egui::Shape::Text(t) if t.galley.text() == "Create" => {
                    Some(t.pos + t.galley.size() * 0.5)
                }
                _ => None,
            });
            output.drop_without_applying_deltas();
            (create, outcome)
        };
        let click = |pos: egui::Pos2| {
            let button = |pressed| egui::Event::PointerButton {
                pos,
                pressed,
                button: egui::PointerButton::Primary,
                modifiers: Default::default(),
            };
            vec![egui::Event::PointerMoved(pos), button(true), button(false)]
        };

        let mut dialog =
            NewProjectDialog::new(ProjectTemplate::Empty, EngineChoice::InheritCurrent);
        let _ = show(&mut dialog, vec![]);
        dialog.template = id;
        let (create, _) = show(&mut dialog, vec![]);
        assert_eq!(dialog.name, "Starter project");
        let (_, submitted) = show(&mut dialog, click(create.unwrap()));
        assert!(
            matches!(submitted, Some(Outcome::Create { name: None, template, .. }) if template == id)
        );

        let mut manual = NewProjectDialog::new(id, EngineChoice::InheritCurrent);
        let _ = show(&mut manual, vec![]);
        let _ = show(&mut manual, vec![]);
        let _ = show(&mut manual, vec![egui::Event::Text(" Сад ".into())]);
        assert!(manual.name.contains("Сад"));
        let custom = manual.name.trim().to_owned();
        manual.template = ProjectTemplate::Empty;
        let (create, _) = show(&mut manual, vec![]);
        let (_, submitted) = show(&mut manual, click(create.unwrap()));
        assert!(
            matches!(submitted, Some(Outcome::Create { name: Some(value), template: ProjectTemplate::Empty, .. }) if value == custom)
        );
    }

    #[test]
    fn new_project_dialog_has_named_fields_and_cancel_only_returns_an_intention() {
        let ctx = egui::Context::default();
        editor_ui::configure(&ctx);
        ctx.enable_accesskit();
        let mut dialog =
            NewProjectDialog::new(ProjectTemplate::Empty, EngineChoice::InheritCurrent);
        let templates = [FirstScene::EMPTY];
        // Floating areas use their first frame for sizing before they paint.
        ctx.run_ui(egui::RawInput::default(), |_| {
            assert!(dialog.show(&ctx, false, &templates).is_none());
        })
        .drop_without_applying_deltas();
        let mut cancel = None;
        for frame in 0..2 {
            let output = ctx.run_ui(egui::RawInput::default(), |_| {
                assert!(dialog.show(&ctx, false, &templates).is_none());
            });
            for label in [
                "New Project",
                "Name",
                "Template",
                "First scene",
                "Cancel",
                "Create",
            ] {
                assert!(
                    output.shapes.iter().any(|shape| matches!(&shape.shape,
                    egui::Shape::Text(text) if text.galley.text() == label)),
                    "Missing {label}"
                );
            }
            let update = output.platform_output.accesskit_update.as_ref().unwrap();
            for (label, value, role) in [
                (
                    "Name",
                    crate::workspace_files::EMPTY_PROJECT_NAME,
                    egui::accesskit::Role::TextInput,
                ),
                (
                    "Template",
                    "Current configuration",
                    egui::accesskit::Role::ComboBox,
                ),
                (
                    "First scene",
                    "Empty scene",
                    egui::accesskit::Role::ComboBox,
                ),
            ] {
                let label_id = update
                    .nodes
                    .iter()
                    .find(|(_, node)| {
                        node.role() == egui::accesskit::Role::Label && node.value() == Some(label)
                    })
                    .unwrap_or_else(|| panic!("Missing accessible label {label}"))
                    .0;
                let (id, control) = update
                    .nodes
                    .iter()
                    .find(|(_, node)| node.role() == role && node.labelled_by().contains(&label_id))
                    .unwrap_or_else(|| panic!("Missing associated control {label}"));
                assert_eq!(control.value(), Some(value));
                if frame == 1 && label == "Name" {
                    assert_eq!(update.focus, *id);
                }
            }
            cancel = output.shapes.iter().find_map(|shape| match &shape.shape {
                egui::Shape::Text(text) if text.galley.text() == "Cancel" => {
                    Some(text.pos + text.galley.size() * 0.5)
                }
                _ => None,
            });
            output.drop_without_applying_deltas();
        }
        let pos = cancel.unwrap();
        let mut result = None;
        let output = ctx.run_ui(
            egui::RawInput {
                events: vec![
                    egui::Event::PointerMoved(pos),
                    egui::Event::PointerButton {
                        pos,
                        button: egui::PointerButton::Primary,
                        pressed: true,
                        modifiers: Default::default(),
                    },
                    egui::Event::PointerButton {
                        pos,
                        button: egui::PointerButton::Primary,
                        pressed: false,
                        modifiers: Default::default(),
                    },
                ],
                ..Default::default()
            },
            |_| {
                result = dialog.show(&ctx, false, &templates);
            },
        );
        assert!(matches!(result, Some(Outcome::Cancel)));
        output.drop_without_applying_deltas();
    }
}
