//! A data-only Inspector for one independently editable game component.
//! No game process, project lookup, extension loading or authoring permission.
use eframe::egui;
use module_engine_core::{component_field_mut, same_component_json};
use module_engine_project::{ComponentSheet, parse_authored_json};
use serde_json::Value;
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

pub(crate) const USAGE: &str =
    "--inspect-component <input.json> <new.json> [--set <field-id> <json-value>]";

pub(crate) fn run(args: &[String]) -> Result<(), String> {
    let [source, output, options @ ..] = args else {
        return Err(USAGE.into());
    };
    let mut sheet = ComponentSheet::open(Path::new(source))?;
    let target = PathBuf::from(output);
    if target.try_exists().map_err(|e| e.to_string())? {
        return Err("Select a new file for the component proposal".into());
    }
    match options {
        [flag, id, json] if flag == "--set" => {
            sheet.edit(id, parse_authored_json(json)?)?;
            return sheet.write_new(&target);
        }
        [] => {}
        _ => return Err(USAGE.into()),
    }
    let inspector = Inspector::new(sheet, target)?;
    let saved = inspector.saved.clone();
    module_engine_native_ui::run(
        crate::project::source_root(),
        egui::ViewportBuilder::default()
            .with_title("ModuleEngine / Component Inspector")
            .with_icon(crate::app_icon::icon())
            .with_inner_size([560., 420.])
            .with_min_inner_size([320., 240.])
            .with_clamp_size_to_monitor_size(true),
        move |ctx, _, _| {
            crate::app::configure_style(ctx);
            Ok(Box::new(inspector))
        },
    )?;
    if saved.load(Ordering::Relaxed) {
        Ok(())
    } else {
        Err("Component editing cancelled. No proposal was written.".into())
    }
}

struct Inspector {
    sheet: ComponentSheet,
    original: Value,
    view: Value,
    output: PathBuf,
    errors: BTreeMap<String, String>,
    failure: Option<String>,
    confirm_close: bool,
    closing: bool,
    saved: Arc<AtomicBool>,
}

impl Inspector {
    fn new(sheet: ComponentSheet, output: PathBuf) -> Result<Self, String> {
        let original = sheet.effective()?;
        Ok(Self {
            sheet,
            view: original.clone(),
            original,
            output,
            errors: BTreeMap::new(),
            failure: None,
            confirm_close: false,
            closing: false,
            saved: Arc::new(AtomicBool::new(false)),
        })
    }
    fn changed(&self) -> bool {
        !same_component_json(Some(&self.view), Some(&self.original))
    }
    fn accept_field(&mut self, id: &str, value: Value) {
        self.failure = None;
        match self.sheet.edit(id, value) {
            Ok(()) => {
                self.errors.remove(id);
            }
            Err(message) => {
                self.errors.insert(id.to_string(), message);
            }
        }
    }
    fn save(&mut self) {
        if self.closing || !self.errors.is_empty() {
            return;
        }
        match self.sheet.write_new(&self.output) {
            Ok(()) => {
                self.saved.store(true, Ordering::Relaxed);
                self.closing = true;
            }
            Err(message) => self.failure = Some(message),
        }
    }
    fn draw(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        egui::Frame::new().inner_margin(16).show(ui, |ui| {
            egui::ScrollArea::vertical().show(ui, |ui| {
                let schema = self.sheet.schema();
                ui.heading(&schema.label);
                ui.small(format!(
                    "{} · {} · schema {}",
                    schema.owner_module, schema.id, schema.version
                ));
                ui.separator();
                let mut updates = Vec::new();
                for field in &schema.fields {
                    let path = schema.field_path(field).expect("validated component path");
                    let value = component_field_mut(&mut self.view, path)
                        .expect("validated component value");
                    if crate::app::properties::value_editor(
                        ui,
                        &field.id,
                        &field.label,
                        &field.value_type,
                        value,
                    ) {
                        updates.push((field.id.clone(), value.clone()));
                    }
                    if let Some(error) = self.errors.get(&field.id) {
                        ui.colored_label(ui.visuals().error_fg_color, error);
                    }
                }
                for (id, value) in updates {
                    self.accept_field(&id, value);
                }
                ui.separator();
                ui.label(
                    "Save a proposal for the game to validate. The original file stays unchanged.",
                );
                ui.monospace(self.output.to_string_lossy());
                if let Some(error) = &self.failure {
                    ui.colored_label(ui.visuals().error_fg_color, error);
                }
                ui.horizontal_wrapped(|ui| {
                    if ui
                        .add_enabled(
                            self.errors.is_empty() && !self.closing,
                            egui::Button::new("Save proposal"),
                        )
                        .clicked()
                    {
                        self.save();
                    }
                    if ui.button("Cancel").clicked() {
                        self.confirm_close = self.changed();
                        self.closing = !self.confirm_close;
                    }
                });
                if !self.closing && ctx.input(|i| i.viewport().close_requested()) && self.changed()
                {
                    ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
                    self.confirm_close = true;
                }
                if self.confirm_close && !self.closing {
                    ui.separator();
                    ui.label("Discard unsaved changes?");
                    ui.horizontal_wrapped(|ui| {
                        if ui.button("Keep editing").clicked() {
                            self.confirm_close = false;
                        }
                        if ui.button("Discard changes").clicked() {
                            self.closing = true;
                        }
                    });
                }
            });
        });
        if self.closing {
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }
    }
}

impl module_engine_native_ui::NativeApp for Inspector {
    fn ui(&mut self, ui: &mut egui::Ui, _window: &module_engine_native_ui::Window) {
        self.draw(ui);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use module_engine_core::{ComponentSchema, PropertySchema, PropertyScope, PropertyType};
    use serde_json::json;
    use std::fs;

    fn fixture() -> (PathBuf, ComponentSheet) {
        let root = std::env::temp_dir().join(format!(
            "studio-form-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        fs::create_dir(&root).unwrap();
        let spec = ComponentSchema {
            id: "studio.move".into(),
            owner_module: "studio.movement".into(),
            version: "3".into(),
            label: "Movement".into(),
            defaults: json!({"visible":true}),
            fields: vec![PropertySchema {
                id: "studio.move.visible".into(),
                label: "Visible".into(),
                scope: PropertyScope::Component {
                    component: "studio.move".into(),
                },
                value_type: PropertyType::Boolean,
                default: json!(true),
                requires_modules: vec![],
                requires_components: vec![],
            }],
            requires_modules: vec![],
            requires_components: vec![],
        };
        (
            root,
            ComponentSheet::capture(&spec, &json!({"extra":null}), &"project").unwrap(),
        )
    }
    fn frame(
        ctx: &egui::Context,
        inspector: &mut Inspector,
        events: Vec<egui::Event>,
    ) -> egui::FullOutput {
        ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(620., 480.),
                )),
                events,
                ..Default::default()
            },
            |ui| inspector.draw(ui),
        )
    }
    fn click(ctx: &egui::Context, inspector: &mut Inspector, label: &str, checkbox: bool) {
        let output = frame(ctx, inspector, vec![]);
        let pos = output.shapes.iter().find_map(|v| match &v.shape {
            egui::Shape::Text(t) if t.galley.text() == label => {
                let mut p = t.pos + t.galley.size() * 0.5;
                if checkbox {
                    p.x = t.pos.x
                        + t.galley.size().x
                        + ctx.global_style().spacing.item_spacing.x
                        + 6.;
                }
                Some(p)
            }
            _ => None,
        });
        output.drop_without_applying_deltas();
        let pos = pos.unwrap_or_else(|| panic!("Missing {label}"));
        for pressed in [true, false] {
            frame(
                ctx,
                inspector,
                vec![
                    egui::Event::PointerMoved(pos),
                    egui::Event::PointerButton {
                        pos,
                        button: egui::PointerButton::Primary,
                        pressed,
                        modifiers: Default::default(),
                    },
                ],
            )
            .drop_without_applying_deltas();
        }
    }
    #[test]
    fn form_edits_actual_widget_and_confirms_cancel_before_new_publication() {
        let (root, sheet) = fixture();
        let src = root.join("component.json");
        sheet.write_new(&src).unwrap();
        let before = fs::read(&src).unwrap();
        let target = root.join("edit.json");
        let ctx = egui::Context::default();
        crate::app::configure_style(&ctx);
        let mut inspector =
            Inspector::new(ComponentSheet::open(&src).unwrap(), target.clone()).unwrap();
        click(&ctx, &mut inspector, "Visible", true);
        assert!(inspector.changed());
        assert_eq!(inspector.sheet.changes()["studio.move.visible"], false);
        click(&ctx, &mut inspector, "Cancel", false);
        assert!(inspector.confirm_close && !inspector.closing && !target.exists());
        click(&ctx, &mut inspector, "Keep editing", false);
        click(&ctx, &mut inspector, "Save proposal", false);
        assert!(inspector.saved.load(Ordering::Relaxed));
        assert_eq!(fs::read(&src).unwrap(), before);
        let response = ComponentSheet::open(&target).unwrap();
        assert_eq!(
            response
                .apply_to(sheet.schema(), &json!({"extra":null}), &"project")
                .unwrap(),
            json!({"extra":null,"visible":false})
        );
        fs::remove_file(src).unwrap();
        fs::remove_file(target).unwrap();
        fs::remove_dir(root).unwrap();
    }

    #[test]
    fn field_command_and_interactive_write_failures_preserve_inputs() {
        let (root, sheet) = fixture();
        let source = root.join("source.json");
        let dest = root.join("copy.json");
        sheet.write_new(&source).unwrap();
        let mut args = vec![
            source.display().to_string(),
            dest.display().to_string(),
            "--set".into(),
            "studio.move.visible".into(),
            "0".into(),
        ];
        assert!(run(&args).is_err());
        assert!(!dest.exists());
        let mut inspector = Inspector::new(sheet, dest.clone()).unwrap();
        args[4] = "false".into();
        run(&args).unwrap();
        let saved = fs::read(&dest).unwrap();
        inspector.save();
        assert!(inspector.failure.is_some() && !inspector.closing);
        assert!(run(&args).is_err());
        assert_eq!(fs::read(&dest).unwrap(), saved);
        fs::remove_file(source).unwrap();
        fs::remove_file(dest).unwrap();
        fs::remove_dir(root).unwrap();
    }
}
