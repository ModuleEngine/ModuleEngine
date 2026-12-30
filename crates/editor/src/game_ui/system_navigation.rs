//! Local navigation and addition policy for the gameplay graph.
use super::*;

pub(super) struct SystemNodeFocus {
    execution: ExecutionGraph,
    node: String,
}

pub(super) enum SystemLibrary {
    Known(BTreeSet<String>),
    Legacy,
    Invalid(String),
}

impl SystemLibrary {
    pub(super) fn from_document(document: &GraphDocument) -> Self {
        if document.engine_profile.is_none() {
            return Self::Legacy;
        }
        match module_engine_project::EngineProfile::from_document(document) {
            Ok(profile) => Self::Known(profile.blueprint.available_modules),
            Err(error) => Self::Invalid(error),
        }
    }

    pub(super) fn rejection(&self, module: &str) -> Option<String> {
        match self {
            Self::Known(modules) if !modules.contains(module) => Some(format!(
                "'{module}' is excluded from this project's Engine library. Include it in Engine Overview before adding a node."
            )),
            Self::Invalid(error) => Some(format!(
                "Cannot check this project's Engine library: {error}. Existing graph data is retained."
            )),
            Self::Known(_) | Self::Legacy => None,
        }
    }

    pub(super) fn additions(
        &self,
        before: &ExecutionGraph,
        after: &ExecutionGraph,
    ) -> Result<(), String> {
        let mut existing = BTreeMap::<_, usize>::new();
        for node in before.stages.iter().flat_map(|stage| &stage.nodes) {
            *existing.entry((&node.id, &node.module)).or_default() += 1;
        }
        for node in after.stages.iter().flat_map(|stage| &stage.nodes) {
            let count = existing.entry((&node.id, &node.module)).or_default();
            if *count > 0 {
                *count -= 1;
            } else if let Some(reason) = self.rejection(&node.module) {
                return Err(reason);
            }
        }
        Ok(())
    }
}

fn require_target(
    graph: &ExecutionGraph,
    stage: &str,
    node: &str,
    module: &str,
) -> Result<(), String> {
    let stages = graph
        .stages
        .iter()
        .filter(|candidate| candidate.name == stage)
        .collect::<Vec<_>>();
    let ids = graph
        .stages
        .iter()
        .flat_map(|stage| &stage.nodes)
        .filter(|candidate| candidate.id == node)
        .count();
    if stages.len() != 1
        || ids != 1
        || !stages[0]
            .nodes
            .iter()
            .any(|candidate| candidate.id == node && candidate.module == module)
    {
        return Err(format!(
            "Gameplay target '{stage} / {node} · {module}' changed or is ambiguous. Return to Engine Overview and choose it again."
        ));
    }
    Ok(())
}

impl GameWorkbench {
    /// Select an exact authored target without applying, resetting or compiling a draft.
    pub(crate) fn focus_system_node(
        &mut self,
        document: &GraphDocument,
        stage: &str,
        node: &str,
        module: &str,
    ) -> Result<(), String> {
        let execution = &document
            .game
            .as_ref()
            .ok_or("This project has no gameplay graph")?
            .execution;
        require_target(execution, stage, node, module)?;
        if self.graph_text_dirty {
            return Err("Gameplay Systems has edited graph JSON. Load it into the draft before navigating to a node; the text is retained.".into());
        }
        if self.params_dirty && self.params_id.as_deref() != Some(node) {
            return Err("Gameplay Systems has unfinished node parameters. Choose Update draft params or Reset params there before switching nodes. The text is retained.".into());
        }
        if let Some(draft) = &self.graph_draft {
            if self.graph_base.as_ref() != Some(execution) {
                return Err("Gameplay Systems has a draft for a different applied graph. Resolve it in Gameplay Systems before navigating; the draft is retained.".into());
            }
            require_target(draft, stage, node, module).map_err(|_| format!("The current Gameplay Systems draft moved, removed or replaced '{node}'. Resolve that draft before navigating; it is retained."))?;
        }
        self.systems.select_only(Some(node.into()));
        self.systems_focus = Some(SystemNodeFocus {
            execution: execution.clone(),
            node: node.into(),
        });
        // A request can start on the service card. After removing a node its
        // service edge may no longer exist, but the module can still be edited.
        self.systems_from_overview = Some(module.into());
        Ok(())
    }

    pub(crate) fn take_systems_overview_request(&mut self) -> Option<String> {
        if std::mem::take(&mut self.systems_overview_request) {
            self.systems_from_overview.clone()
        } else {
            None
        }
    }

    pub(super) fn focus_system_canvas(&mut self, ui: &mut egui::Ui, nodes: &[CanvasNode]) {
        let Some(focus) = self.systems_focus.take() else {
            return;
        };
        let Some(node) = nodes.iter().find(|node| node.id == focus.node) else {
            self.error = Some(format!(
                "Node '{}' has no installed visual descriptor; its authored data is retained.",
                focus.node
            ));
            return;
        };
        let height = 28. + 24. * node.inputs.len().max(node.outputs.len()).max(1) as f32 + 28.;
        let bounds = egui::Rect::from_min_size(
            egui::Pos2::from(node.position),
            Vec2::new(canvas::NODE_WIDTH, height),
        );
        // Keep the user's zoom and authored node arrangement. Only this local view pans.
        self.systems.pan = ui.available_size().max(Vec2::new(100., 100.)) * 0.5
            - bounds.center().to_vec2() * self.systems.zoom;
        ui.ctx().memory_mut(|memory| {
            memory.request_focus(ui.make_persistent_id(("game-systems", &node.id, "header")))
        });
    }

    pub(super) fn systems_navigation_ui(&mut self, ui: &mut egui::Ui, execution: &ExecutionGraph) {
        if self.systems_from_overview.is_some() {
            if ui.button("Back to Engine Overview").clicked() {
                self.systems_overview_request = true;
            }
            if !self.has_graph_draft() {
                ui.small(
                    "Edits start in a draft. Apply graph draft updates the project in memory.",
                );
            }
        }
        if self
            .systems_focus
            .as_ref()
            .is_some_and(|focus| &focus.execution != execution)
        {
            // Only the pending pan is stale. The graph itself remains editable.
            self.systems_focus = None;
            if !self.params_dirty {
                self.systems.select_only(None);
            }
            ui.colored_label(Color32::LIGHT_RED, "The applied graph changed before navigation. Return to Engine Overview and choose the node again. Your draft is retained.");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture() -> GraphDocument {
        let mut document = demo_document(WorldKind::Objects);
        document.game = Some(GameProject::demo());
        document
    }

    fn target(document: &GraphDocument) -> (String, String, String) {
        let stage = &document.game.as_ref().unwrap().execution.stages[0];
        (
            stage.name.clone(),
            stage.nodes[0].id.clone(),
            stage.nodes[0].module.clone(),
        )
    }

    #[test]
    fn overview_system_focus_preserves_compatible_draft_and_document() {
        let document = fixture();
        let original = document.clone();
        let (stage, node, module) = target(&document);
        let mut workbench = GameWorkbench::default();
        let mut draft = document.game.as_ref().unwrap().execution.clone();
        draft.stages[0].nodes[0].params = json!({"unknown": null});
        workbench.stage_execution_draft_for_test(&document, draft.clone());
        let text = workbench.graph_text.clone();
        workbench
            .focus_system_node(&document, &stage, &node, &module)
            .unwrap();
        assert_eq!(workbench.systems.selected.as_deref(), Some(node.as_str()));
        assert_eq!(workbench.graph_draft, Some(draft));
        assert_eq!(workbench.graph_text, text);
        assert_eq!(document, original);
        assert!(workbench.host.is_none() && workbench.preview_host.is_none());
        assert!(workbench.graph_request.is_none() && workbench.graph_apply.is_none());
    }

    #[test]
    fn overview_keeps_unloaded_node_text_and_selection_until_explicit_resolution() {
        let mut document = fixture();
        let (stage, id, module) = target(&document);
        let nodes = &mut document.game.as_mut().unwrap().execution.stages[0].nodes;
        let mut another = nodes[0].clone();
        another.id.push_str("-other");
        let other = another.id.clone();
        nodes.push(another);
        let original = document.clone();
        let graph = &document.game.as_ref().unwrap().execution;
        for text in [r#"{"extra":null}"#, r#"{"partial":"#] {
            let mut workbench = GameWorkbench::default();
            workbench.stage_execution_draft_for_test(&document, graph.clone());
            workbench.systems.select_only(Some(id.clone()));
            workbench.params_id = Some(id.clone());
            let mut node = graph.stages[0].nodes[0].clone();
            let ctx = egui::Context::default();
            // Start from a cleared field and type through the same text edit as the panel.
            for events in [vec![], vec![egui::Event::Text(text.into())]] {
                ctx.run_ui(
                    egui::RawInput {
                        focused: true,
                        events,
                        ..Default::default()
                    },
                    |ui| {
                        workbench.system_params_ui(ui, &mut node).request_focus();
                    },
                )
                .drop_without_applying_deltas();
            }
            assert!(workbench.has_graph_draft());
            assert!(
                workbench
                    .focus_system_node(&document, &stage, &other, &module)
                    .unwrap_err()
                    .contains("Update draft params")
            );
            assert_eq!(workbench.systems.selected.as_ref(), Some(&id));
            assert_eq!(workbench.params_id.as_ref(), Some(&id));
            assert_eq!(workbench.params, text);
            assert!(workbench.systems_focus.is_none());
            assert_eq!(workbench.graph_draft.as_ref(), Some(graph));
            assert_eq!(node.params, graph.stages[0].nodes[0].params);
            assert_eq!(document, original);
            workbench.discard_graph_draft();
            assert!(!workbench.has_graph_draft());
            workbench
                .focus_system_node(&document, &stage, &other, &module)
                .unwrap();
            assert_eq!(workbench.systems.selected.as_ref(), Some(&other));
        }
    }

    #[test]
    fn changed_graph_drops_stale_pan_without_sticking_or_erasing_a_draft() {
        let document = fixture();
        let (stage, id, module) = target(&document);
        let mut workbench = GameWorkbench::default();
        workbench
            .focus_system_node(&document, &stage, &id, &module)
            .unwrap();
        let mut changed = document.game.as_ref().unwrap().execution.clone();
        changed.stages[0].name.push_str(" changed");
        let mut draft = changed.clone();
        draft.stages[0].nodes[0].params = json!({"keep": null});
        workbench.stage_execution_draft_for_test(&document, draft.clone());
        let ctx = egui::Context::default();
        ctx.run_ui(egui::RawInput::default(), |ui| {
            workbench.systems_navigation_ui(ui, &changed);
        })
        .drop_without_applying_deltas();
        assert!(workbench.systems_focus.is_none());
        assert!(workbench.systems.selected.is_none());
        assert_eq!(workbench.graph_draft, Some(draft));
        assert!(workbench.has_graph_draft());
    }

    #[test]
    fn overview_system_focus_rejects_changed_target_and_retains_incompatible_draft() {
        let document = fixture();
        let (stage, node, module) = target(&document);
        let mut workbench = GameWorkbench::default();
        let mut draft = document.game.as_ref().unwrap().execution.clone();
        draft.stages[0].nodes.remove(0);
        workbench.stage_execution_draft_for_test(&document, draft.clone());
        assert!(
            workbench
                .focus_system_node(&document, &stage, &node, &module)
                .is_err()
        );
        assert_eq!(workbench.graph_draft, Some(draft));
        assert!(workbench.systems.selected.is_none());
        workbench.graph_text_dirty = true;
        assert!(
            workbench
                .focus_system_node(&document, &stage, &node, &module)
                .unwrap_err()
                .contains("JSON")
        );
        workbench.graph_text_dirty = false;
        let mut changed = document.clone();
        changed.game.as_mut().unwrap().execution.stages[0]
            .name
            .push_str(" changed");
        assert!(
            workbench
                .focus_system_node(&changed, &stage, &node, &module)
                .is_err()
        );
    }

    #[test]
    fn overview_system_focus_centers_saved_position_without_changing_zoom_or_layout() {
        let document = fixture();
        let (stage, id, module) = target(&document);
        let mut workbench = GameWorkbench::default();
        workbench.systems.zoom = 0.8;
        workbench.positions.insert(id.clone(), [1900., -700.]);
        let positions = workbench.positions.clone();
        workbench
            .focus_system_node(&document, &stage, &id, &module)
            .unwrap();
        let node = CanvasNode {
            id,
            label: stage,
            subtitle: module,
            position: [1900., -700.],
            inputs: vec![],
            outputs: vec![],
            expandable: false,
            opaque: false,
        };
        let context = egui::Context::default();
        let mut output = context.run_ui(egui::RawInput::default(), |ui| {
            let center = ui.available_size().max(Vec2::new(100., 100.)) * 0.5;
            workbench.focus_system_canvas(ui, std::slice::from_ref(&node));
            let graph_center = Vec2::new(2010., -660.) * 0.8 + workbench.systems.pan;
            assert!((graph_center - center).length() < 0.001);
        });
        output.textures_delta.clear();
        assert_eq!(workbench.systems.zoom, 0.8);
        assert_eq!(workbench.positions, positions);
        assert!(workbench.systems_focus.is_none());
        assert!(workbench.graph_draft.is_none());
    }

    #[test]
    fn overview_system_focus_refuses_ambiguous_stage_and_stale_draft_base() {
        let mut document = fixture();
        let (stage, node, module) = target(&document);
        let mut workbench = GameWorkbench::default();
        let draft = document.game.as_ref().unwrap().execution.clone();
        workbench.stage_execution_draft_for_test(&document, draft.clone());
        document.game.as_mut().unwrap().execution.stages[0].nodes[0].params =
            json!({"changed": true});
        assert!(
            workbench
                .focus_system_node(&document, &stage, &node, &module)
                .unwrap_err()
                .contains("different applied graph")
        );
        assert_eq!(workbench.graph_draft, Some(draft));
        document
            .game
            .as_mut()
            .unwrap()
            .execution
            .stages
            .push(SystemStage {
                name: stage.clone(),
                nodes: vec![],
            });
        assert!(
            workbench
                .focus_system_node(&document, &stage, &node, &module)
                .unwrap_err()
                .contains("ambiguous")
        );
    }

    #[test]
    fn library_additions_reject_excluded_nodes_without_erasing_existing_unknown_data() {
        let document = fixture();
        let before = document.game.as_ref().unwrap().execution.clone();
        let library = SystemLibrary::Known(BTreeSet::new());
        assert!(library.additions(&before, &before).is_ok());
        let mut after = before.clone();
        let mut added = after.stages[0].nodes[0].clone();
        added.id.push_str("-new");
        after.stages[0].nodes.push(added);
        assert!(
            library
                .additions(&before, &after)
                .unwrap_err()
                .contains("excluded")
        );
        after.stages[0].nodes.last_mut().unwrap().id = before.stages[0].nodes[0].id.clone();
        assert!(library.additions(&before, &after).is_err());
        assert_eq!(document.game.as_ref().unwrap().execution, before);
    }

    #[test]
    fn legacy_library_keeps_existing_addition_policy_without_claiming_availability() {
        let mut document = fixture();
        document.engine_profile = None;
        let library = SystemLibrary::from_document(&document);
        assert!(matches!(library, SystemLibrary::Legacy));
        assert!(library.rejection("game.audio").is_none());
        document.engine_profile = Some(json!({"invalid": true}));
        assert!(
            SystemLibrary::from_document(&document)
                .rejection("game.audio")
                .is_some()
        );
    }
}
