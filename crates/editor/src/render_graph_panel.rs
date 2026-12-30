//! Render graph shell; graph gestures return the existing CanvasAction values.
use super::{Editor, editor_ui, ui_kit::tokens};
use crate::canvas::{self, CanvasEdge};
use eframe::egui;
impl Editor {
    /// Exercise the real inspector at unit zoom, separately from the existing
    /// overview capture. Only the isolated verification profile may replace its layout.
    #[cfg(feature = "verification")]
    pub(super) fn prepare_selected_pass_capture(&mut self) -> Result<(), String> {
        use super::{DockLayout, EditorType, registered_pass_renderer};
        if !self.can_author_engine() || crate::ui_capture::capture_geometry()?.is_none() {
            return Err("Selected pass capture requires an isolated Full editor capture".into());
        }
        let renderer = registered_pass_renderer(&self.document, &self.registry)
            .ok_or("No registered pass renderer")?;
        let index = self
            .document
            .root
            .nodes
            .iter()
            .position(|n| n.id == renderer.id)
            .ok_or("No root renderer")?;
        let node = renderer
            .subgraph
            .as_ref()
            .and_then(|g| g.nodes.iter().find(|n| n.module == "gpu.ssao"))
            .ok_or("Selected pass capture requires an existing SSAO node")?;
        let selected = node.id.clone();
        let [x, y] = node.position;
        self.engine_layout = DockLayout::single(EditorType::ModuleGraph);
        self.reveal_editor(EditorType::ModuleGraph);
        if !self
            .engine_layout
            .panes()
            .into_iter()
            .any(|(id, ty)| Some(id) == self.active_window() && ty == EditorType::ModuleGraph)
        {
            return Err("Cannot focus the render graph".into());
        }
        self.graph_path = vec![index];
        self.graph_canvas.home();
        self.graph_canvas.pan = egui::vec2(108. - x, 38. - y);
        self.graph_canvas.select_only(Some(selected));
        Ok(())
    }

    pub(super) fn graph_panel(&mut self, ui: &mut egui::Ui) {
        ui.horizontal_wrapped(|ui| {
            if !self.graph_path.is_empty()
                && editor_ui::icon_button_sized(
                    ui,
                    editor_ui::Icon::Back,
                    "Parent graph",
                    true,
                    false,
                    editor_ui::BUTTON_HEIGHT,
                )
                .clicked()
            {
                self.graph_path.pop();
                self.graph_canvas.home();
                self.graph_canvas.zoom = 0.82;
                self.graph_canvas.selected = None;
            }
            super::ui_kit::badge(ui, &self.document.name);
            let mut scope = &self.document.root;
            for index in &self.graph_path {
                if let Some(node) = scope.nodes.get(*index) {
                    super::ui_kit::badge(ui, &node.label);
                    if let Some(child) = &node.subgraph {
                        scope = child;
                    }
                }
            }
            ui.label(format!("{:.0}%", self.graph_canvas.zoom * 100.));
            if ui.button("Frame all").clicked() {
                let nodes = self.engine_nodes();
                canvas::frame_all(&mut self.graph_canvas, &nodes);
            }
        });
        if let Some(message) = &self.graph_canvas.message {
            ui.colored_label(tokens::WARNING, message);
        }
        let nodes = self.engine_nodes();
        let edges = self
            .graph()
            .edges
            .iter()
            .map(|e| CanvasEdge {
                from_node: e.from_node.clone(),
                from_port: e.from_port.clone(),
                to_node: e.to_node.clone(),
                to_port: e.to_port.clone(),
            })
            .collect::<Vec<_>>();
        let search = std::mem::take(&mut self.module_search);
        self.graph_canvas.palette = self
            .module_choices(&self.graph_path)
            .into_iter()
            .map(|d| (d.id, d.label))
            .collect();
        self.module_search = search;
        self.graph_canvas.allow_delete =
            self.can_author_engine() && !self.json_dirty && !self.node_drafts.has_pending();
        self.graph_canvas.delete_reason = self.node_drafts.has_pending().then(|| {
            "Apply or discard module parameter drafts before deleting nodes or wires.".into()
        });
        let actions = canvas::draw(ui, &mut self.graph_canvas, &nodes, &edges);
        self.engine_actions(actions);
    }
    pub(super) fn module_graph_area(&mut self, ui: &mut egui::Ui) {
        let rect = ui.available_rect_before_wrap();
        if rect.width() < tokens::GRAPH_SPLIT_MIN_WIDTH {
            let key = ui.make_persistent_id("compact-node-inspector");
            let mut detail = ui.ctx().data(|d| d.get_temp::<bool>(key)).unwrap_or(false);
            ui.horizontal(|ui| {
                ui.selectable_value(&mut detail, false, "Graph");
                ui.selectable_value(&mut detail, true, "Selected node");
            });
            ui.ctx().data_mut(|d| d.insert_temp(key, detail));
            if detail {
                egui::ScrollArea::vertical().show(ui, |ui| self.node_inspector(ui));
            } else {
                self.graph_panel(ui);
            }
            return;
        }
        let mut graph = rect;
        let render = self.is_gpu_graph_scope(&self.graph_path);
        let selected = self.graph_canvas.selected.as_ref().and_then(|id| {
            self.graph()
                .nodes
                .iter()
                .find(|n| &n.id == id)
                .map(|n| n.position)
        });
        let was_full = self
            .graph_canvas
            .layout
            .rect
            .is_some_and(|old| (old.width() - rect.width()).abs() < 1.);
        // Keep the canvas stable during a drag that began with no selection.
        let show_inspector = !render
            || self.json_dirty
            || (selected.is_some() && !(was_full && self.graph_canvas.node_drag_active));
        if show_inspector {
            let side = (rect.width() * tokens::NODE_INSPECTOR_FRACTION).clamp(
                tokens::NODE_INSPECTOR_MIN_WIDTH,
                tokens::NODE_INSPECTOR_MAX_WIDTH,
            );
            graph.max.x -= side + editor_ui::ISLAND_GAP;
            if render
                && was_full
                && let Some([x, _]) = selected
            {
                // Only move a newly covered node. Normal zoom and pan remain manual.
                let state = &mut self.graph_canvas;
                let left = state.pan.x + x * state.zoom;
                let right = left + canvas::NODE_WIDTH * state.zoom;
                if left < rect.width() && right > graph.width() - 10. {
                    state.pan.x -= (right - graph.width() + 10.).min((left - 10.).max(0.));
                }
            }
        }
        ui.scope_builder(
            egui::UiBuilder::new()
                .id_salt("module-canvas")
                .max_rect(graph),
            |ui| {
                ui.set_clip_rect(graph.intersect(ui.clip_rect()));
                self.graph_panel(ui);
            },
        );
        if !show_inspector {
            return;
        }
        let inspector = egui::Rect::from_min_max(
            egui::pos2(graph.right() + editor_ui::ISLAND_GAP, rect.top()),
            rect.max,
        );
        ui.scope_builder(
            egui::UiBuilder::new()
                .id_salt("module-inspector")
                .max_rect(inspector),
            |ui| {
                ui.set_clip_rect(inspector.intersect(ui.clip_rect()));
                egui::ScrollArea::vertical().show(ui, |ui| self.node_inspector(ui));
            },
        );
    }
}
