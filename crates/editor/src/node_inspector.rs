//! Selected-node presentation; document-owned drafts and validation stay in Editor.
use super::{CanvasAction, Editor, ModuleRole, RichText, is_render_pass};
use eframe::egui;
impl Editor {
    pub(super) fn node_inspector(&mut self, ui: &mut egui::Ui) {
        if self.json_dirty {
            ui.label("Apply or discard the JSON draft to edit nodes.");
            return;
        }
        let selected = self.graph_canvas.selected.clone();
        let Some(node) = selected
            .as_ref()
            .and_then(|id| self.graph().nodes.iter().find(|n| &n.id == id))
            .cloned()
        else {
            ui.label(
                RichText::new("Select a node to configure it. Double-click to expand the module.")
                    .color(super::editor_ui::SECONDARY),
            );
            return;
        };
        super::ui_kit::section_strip(ui, "Selected node");
        ui.label(RichText::new(&node.label).strong());
        ui.monospace(&node.module);
        if let Some(descriptor) = self.registry.descriptor(&node.module) {
            ui.label(&descriptor.description);
        }
        super::ui_kit::section_strip(ui, "Ports");
        if let Some((inputs, outputs)) = module_engine_core::node_ports(&node, &self.registry) {
            for (direction, ports) in [("Input", inputs), ("Output", outputs)] {
                for port in ports {
                    super::ui_kit::labelled_row(
                        ui,
                        direction,
                        super::editor_ui::FORM_LABEL_WIDTH,
                        |ui| {
                            ui.label(&port.name);
                            ui.monospace(&port.data_type);
                        },
                    );
                }
            }
        }
        let Some(key) = self.node_draft_key(&node.id) else {
            return;
        };
        let (mut text, pending, conflict) = self.node_drafts.view(&key, &node.module, &node.params);
        let author = self.can_author_engine();
        ui.add_enabled_ui(author && !pending, |ui| {
            if is_render_pass(&self.registry, &node.module) {
                self.gpu_pass_controls(ui, &node);
            }
            if self
                .registry
                .has_role(&node.module, ModuleRole::ScalarValue)
            {
                let mut value = node
                    .params
                    .get("value")
                    .and_then(serde_json::Value::as_f64)
                    .unwrap_or(1.0);
                if ui
                    .add(
                        egui::DragValue::new(&mut value)
                            .speed(0.02)
                            .prefix("value = "),
                    )
                    .changed()
                    && let Some(target) =
                        self.graph_mut().nodes.iter_mut().find(|n| n.id == node.id)
                {
                    target.params["value"] = serde_json::json!(value);
                    self.changed(false);
                }
            }
        });
        ui.horizontal_wrapped(|ui| {
            if node.subgraph.is_some() && ui.button("Open graph").clicked() {
                self.engine_actions(vec![CanvasAction::Open(node.id.clone())]);
            }
            if self.registry.script_mode(&node.module).is_some() && ui.button("Edit Rust").clicked()
            {
                self.engine_actions(vec![CanvasAction::Open(node.id.clone())]);
            }
            if ui
                .add_enabled(
                    author && !self.node_drafts.has_pending(),
                    egui::Button::new("Delete"),
                )
                .clicked()
            {
                self.delete_engine_node(&node.id);
            }
        });
        super::ui_kit::collapsible_section(ui, "Module parameters (JSON)", false, |ui| {
            if conflict {
                ui.colored_label(
                    ui.visuals().warn_fg_color,
                    "Parameters changed outside this draft. Discard to load current values.",
                );
            } else if pending {
                ui.label(
                    "Unapplied parameters — retained across views. Apply or Discard before saving.",
                );
            }
            let response = ui.add_enabled(
                author,
                egui::TextEdit::multiline(&mut text)
                    .id_salt(("node-parameters", &key))
                    .font(egui::TextStyle::Monospace)
                    .desired_rows(4)
                    .desired_width(f32::INFINITY),
            );
            if response.changed() {
                self.node_drafts
                    .update(key.clone(), &node.module, &node.params, text);
            }
            ui.horizontal_wrapped(|ui| {
                if ui
                    .add_enabled(author && !conflict, egui::Button::new("Apply parameters"))
                    .clicked()
                {
                    match self.apply_node_parameters(&key) {
                        Ok(true) => self.status = "Module parameters applied.".into(),
                        Ok(false) => self.status = "Module parameters are unchanged.".into(),
                        Err(error) => self.status = error,
                    }
                }
                if ui
                    .add_enabled(
                        self.node_drafts.has_pending(),
                        egui::Button::new("Discard parameters"),
                    )
                    .clicked()
                {
                    self.node_drafts.discard(&key);
                }
            });
        });
    }
}
