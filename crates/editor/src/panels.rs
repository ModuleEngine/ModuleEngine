use super::*;

impl Editor {
    pub(super) fn gpu_pass_controls(&mut self, ui: &mut egui::Ui, node: &module_engine_core::Node) {
        let mut params = node.params.clone();
        let mut changed = false;
        let lighting = module_engine_vulkan::has_lighting_controls(&node.module);
        if lighting {
            if !params.is_null() && !params.is_object() {
                ui.label("Restore object parameters to edit the lighting choices.");
                return;
            }
            for (key, label, options) in [
                (
                    "lighting_model",
                    "Direct lighting",
                    &[("ggx", "GGX"), ("lambert", "Lambert")][..],
                ),
                (
                    "shadow_policy",
                    "Directional shadow range",
                    &[
                        ("inherit", "Follow graph"),
                        ("standard", "Standard (80 units)"),
                        ("short_range", "Short range (24 units)"),
                    ][..],
                ),
            ] {
                let default = options[0].0;
                let old = params
                    .get(key)
                    .map(|value| value.as_str().unwrap_or(""))
                    .unwrap_or(default)
                    .to_owned();
                let mut choice = old.clone();
                let name = options
                    .iter()
                    .find(|(value, _)| *value == choice)
                    .map_or("Invalid selection", |(_, name)| *name);
                egui::ComboBox::from_label(label)
                    .selected_text(name)
                    .show_ui(ui, |ui| {
                        for &(value, title) in options {
                            ui.selectable_value(&mut choice, value.into(), title);
                        }
                    });
                if choice != old {
                    if choice == default {
                        if let Some(params) = params.as_object_mut() {
                            params.remove(key);
                        }
                    } else {
                        params[key] = serde_json::json!(choice);
                    }
                    changed = true;
                }
            }
        }
        let tone = tone_control(&self.registry, &node.module);
        if tone == Some("mode") {
            let mut mode = params
                .get("mode")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("aces")
                .to_owned();
            let old = mode.clone();
            egui::ComboBox::from_id_salt("tone-mode")
                .selected_text(&mode)
                .show_ui(ui, |ui| {
                    ui.selectable_value(&mut mode, "aces".into(), "ACES");
                    ui.selectable_value(&mut mode, "reinhard".into(), "Reinhard");
                });
            if mode != old {
                params["mode"] = serde_json::Value::String(mode);
                changed = true;
            }
        }
        if tone == Some("tone_curve") {
            let old = params
                .get("tone_curve")
                .and_then(|value| value.as_f64())
                .unwrap_or(0.);
            let mut curve = old;
            egui::ComboBox::from_id_salt("camera-tone-curve")
                .selected_text(if curve == 1. { "AgX" } else { "ACES" })
                .show_ui(ui, |ui| {
                    ui.selectable_value(&mut curve, 0., "ACES");
                    ui.selectable_value(&mut curve, 1., "AgX");
                });
            if curve != old {
                params["tone_curve"] = serde_json::json!(curve);
                changed = true;
            }
        }
        let manifest = gpu_node_manifest(node, &self.registry);
        if let Some(manifest) = &manifest {
            for name in &manifest.parameters {
                if tone == Some(name.as_str()) {
                    continue;
                }
                let spec = module_engine_vulkan::builtin_scalar(&node.module, name);
                let mut value = params
                    .get(name)
                    .and_then(serde_json::Value::as_f64)
                    .unwrap_or_else(|| spec.map_or(1., |spec| spec.default));
                let mut control = egui::DragValue::new(&mut value)
                    .speed(if name == "shutter_seconds" {
                        0.0005
                    } else {
                        0.02
                    })
                    .prefix(format!("{name} = "));
                if let Some(spec) = spec {
                    control = control.range(spec.min..=spec.max);
                }
                if ui.add(control).changed() {
                    params[name] = serde_json::json!(value);
                    changed = true;
                }
            }
            if matches!(
                stock_pass_role(&self.registry, &node.module),
                Some(
                    PassRole::AmbientOcclusion
                        | PassRole::SpatialAntialiasing
                        | PassRole::TemporalResolve
                        | PassRole::Bloom
                        | PassRole::AutoExposure
                )
            ) {
                let mut enabled = params
                    .get("enabled")
                    .and_then(serde_json::Value::as_bool)
                    .unwrap_or(true);
                if ui
                    .checkbox(&mut enabled, "Base pass enabled")
                    .on_hover_text("This is the authored graph setting. An exposed Project variant or matching condition can override it. Project Settings shows the resolved authored effect; disabling keeps the pass in the graph.")
                    .changed()
                {
                    params["enabled"] = serde_json::json!(enabled);
                    changed = true;
                }
                ui.label("Disabled keeps the pass. Delete removes it and its exposed controls; Undo restores the whole edit.");
            }
            egui::CollapsingHeader::new("GPU resource contracts").show(ui, |ui| {
                for spec in manifest.inputs.iter().chain(&manifest.outputs) {
                    ui.label(
                        RichText::new(format!(
                            "{} · {} · {} · {} · samples {}",
                            spec.name, spec.semantic, spec.format, spec.access, spec.samples
                        ))
                        .size(12.0),
                    );
                }
            });
        }
        if changed {
            if lighting {
                if let Err(error) = self.apply_lighting_parameters(&node.id, params) {
                    self.status = error;
                }
            } else {
                if let Some(target) = self.graph_mut().nodes.iter_mut().find(|n| n.id == node.id) {
                    target.params = params;
                }
                self.changed(true);
            }
        }
        if self
            .registry
            .has_role(&node.module, ModuleRole::ShaderManifestPorts)
        {
            self.post_effect_package_controls(ui, node);
            if post_effect_packages::binding(node).is_some() {
                return;
            }
            if ui.button("Edit HLSL").clicked() {
                self.current_shader = node
                    .params
                    .get("source_id")
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or_default()
                    .into();
                self.tab = Tab::Shader;
            }
            ui.horizontal_wrapped(|ui| {
                if ui.button("New Compute template").clicked() {
                    self.set_custom_shader_template(&node.id, false);
                }
                if ui.button("New Scene template").clicked() {
                    self.set_custom_shader_template(&node.id, true);
                }
            });
        } else if let (Some(source), Some(mut manifest)) = (
            module_engine_vulkan::builtin_hlsl_source(&node.module),
            module_engine_vulkan::builtin_manifest(&node.module),
        ) && ui.button("Replace with editable Custom HLSL").clicked()
        {
            if manifest.stage == "raster" {
                manifest.vertex_entry = Some("mainVS".into());
            }
            let key = format!(
                "{}_editable_{}",
                node.id,
                self.document.shader_sources.len()
            );
            self.document
                .shader_sources
                .insert(key.clone(), source.into());
            if let Some(target) = self.graph_mut().nodes.iter_mut().find(|n| n.id == node.id) {
                for parameter in &manifest.parameters {
                    if target.params.get(parameter).is_none()
                        && let Some(spec) =
                            module_engine_vulkan::builtin_scalar(&target.module, parameter)
                    {
                        target.params[parameter] = serde_json::json!(spec.default);
                    }
                }
                target.module = "gpu.custom".into();
                if module_engine_vulkan::has_lighting_controls(&node.module)
                    && let Some(params) = target.params.as_object_mut()
                {
                    params.remove("lighting_model");
                    params.remove("shadow_policy");
                }
                target.params["source_id"] = serde_json::json!(key);
                target.params["manifest"] = serde_json::to_value(manifest).unwrap();
            }
            self.current_shader = key;
            self.tab = Tab::Shader;
            self.changed(true);
        }
    }

    pub(super) fn apply_lighting_parameters(
        &mut self,
        id: &str,
        params: serde_json::Value,
    ) -> Result<(), String> {
        if !self.can_author_engine() {
            return Err("Lighting choices require complete matching Engine sources.".into());
        }
        let graph = self.graph();
        let index = graph
            .nodes
            .iter()
            .position(|node| {
                node.id == id && module_engine_vulkan::has_lighting_controls(&node.module)
            })
            .ok_or("The stock lighting pass is no longer available.")?;
        validate_lighting_parameters(graph, index, &params)?;
        self.graph_mut().nodes[index].params = params;
        self.changed(true);
        Ok(())
    }

    fn set_custom_shader_template(&mut self, id: &str, raster: bool) {
        let key = format!(
            "{id}_{}_{}",
            if raster { "scene" } else { "compute" },
            self.document.shader_sources.len()
        );
        let (manifest, source) = if raster {
            (
                module_engine_vulkan::custom_raster_manifest(),
                module_engine_vulkan::demo_custom_raster_source(),
            )
        } else {
            (
                module_engine_vulkan::custom_compute_manifest(),
                module_engine_vulkan::demo_custom_compute_source(),
            )
        };
        self.document.shader_sources.insert(key.clone(), source);
        if let Some(node) = self.graph_mut().nodes.iter_mut().find(|n| n.id == id) {
            node.params = serde_json::json!({"source_id":key,"manifest":manifest});
            node.params[if raster { "shift" } else { "gain" }] =
                serde_json::json!(if raster { 0.0 } else { 1.0 });
        }
        self.current_shader = key;
        self.tab = Tab::Shader;
        self.changed(true);
    }

    pub(super) fn shader_panel(&mut self, ui: &mut egui::Ui) {
        if !self
            .document
            .shader_sources
            .contains_key(&self.current_shader)
        {
            self.current_shader = self
                .document
                .shader_sources
                .keys()
                .next()
                .cloned()
                .unwrap_or_default();
        }
        let mut packaged =
            post_effect_packages::bound_source(&self.document.root, &self.current_shader);
        ui.horizontal_wrapped(|ui| {
            ui.heading("Custom / HLSL");
            egui::ComboBox::from_id_salt("shader-choice")
                .selected_text(&self.current_shader)
                .show_ui(ui, |ui| {
                    for key in self.document.shader_sources.keys() {
                        ui.selectable_value(&mut self.current_shader, key.clone(), key);
                    }
                });
            packaged =
                post_effect_packages::bound_source(&self.document.root, &self.current_shader);
            if ui
                .add_enabled(
                    !packaged
                        && self
                            .document
                            .shader_sources
                            .contains_key(&self.current_shader),
                    egui::Button::new("Apply HLSL"),
                )
                .on_disabled_hover_text("Select an editable HLSL source.")
                .clicked()
            {
                self.rebuild();
            }
            let consumers = shader_consumers(&self.document.root, &self.current_shader);
            ui.add_enabled_ui(!consumers.is_empty(), |ui| {
                ui.menu_button("Used by", |ui| {
                    for (path, label) in &consumers {
                        if ui.button(label).clicked() {
                            self.graph_path = path.clone();
                            self.graph_canvas.home();
                            self.tab = Tab::Graph;
                            ui.close();
                        }
                    }
                });
            });
        });
        ui.label(if packaged {
            "Installed post-effect source. Select a package version in the pass inspector to replace it."
        } else {
            "Edit standard HLSL. Resources, stages, and entry points are declared in the selected node's manifest. A compilation error preserves the previous working renderer."
        });
        if self.preview_builder.is_pending() {
            ui.label("Compiling GPU passes in the background…");
        }
        if let Some(error) = &self.preview_builder.error {
            egui::CollapsingHeader::new("GPU candidate diagnostics")
                .default_open(true)
                .show(ui, |ui| {
                    ui.colored_label(Color32::from_rgb(246, 134, 130), error);
                });
        }
        let Some(source) = self.document.shader_sources.get_mut(&self.current_shader) else {
            ui.label("Expand Vulkan renderer and add Custom HLSL, or replace the selected built-in pass with Custom.");
            return;
        };
        if ui
            .add_sized(
                ui.available_size(),
                egui::TextEdit::multiline(source)
                    .interactive(!packaged)
                    .font(egui::TextStyle::Monospace)
                    .code_editor()
                    .desired_width(f32::INFINITY),
            )
            .changed()
        {
            self.changed(false);
            self.status = "HLSL changed; click Apply HLSL to compile".into();
        }
    }

    pub(super) fn command_inspector(&mut self, ui: &mut egui::Ui) {
        let node = self
            .code_canvas
            .selected
            .as_ref()
            .and_then(|id| {
                self.command_program
                    .as_ref()?
                    .nodes()
                    .iter()
                    .find(|n| &n.id == id)
            })
            .cloned();
        let Some(node) = node else {
            ui.label("Select a command parameter: number, string, or flag. A visual edit changes Rust and starts candidate compilation.");
            return;
        };
        ui.label(RichText::new(&node.label).strong());
        if self.source_error.is_some() {
            ui.label("Visual edits are unavailable for the current source");
            return;
        }
        let result = match node.kind {
            CommandNodeKind::Number { mut value } => ui
                .add(egui::DragValue::new(&mut value).speed(0.05))
                .changed()
                .then(|| {
                    self.command_program
                        .as_mut()
                        .unwrap()
                        .set_number(&node.id, value)
                }),
            CommandNodeKind::Text { mut value } => {
                ui.text_edit_singleline(&mut value).changed().then(|| {
                    self.command_program
                        .as_mut()
                        .unwrap()
                        .set_string(&node.id, &value)
                })
            }
            CommandNodeKind::Boolean { mut value } => {
                ui.checkbox(&mut value, "Value").changed().then(|| {
                    self.command_program
                        .as_mut()
                        .unwrap()
                        .set_boolean(&node.id, value)
                })
            }
            CommandNodeKind::Opaque { source } => {
                ui.label(RichText::new(source).monospace());
                ui.label("This Rust fragment is edited as text and executed by the compiler");
                None
            }
            _ => {
                ui.label(
                    "Command inputs show its parameters. Rust code defines the command order.",
                );
                None
            }
        };
        if let Some(result) = result {
            match result {
                Ok(()) => {
                    self.sync_program_source(false);
                    self.status = "Parameter changed in the Rust source".into();
                }
                Err(error) => self.status = error.to_string(),
            }
        }
    }

    pub(super) fn checkpoint_restore_blocker(&self) -> Option<String> {
        if self.json_dirty || self.game_workbench.has_graph_draft() {
            return Some(
                "Apply or discard the JSON and Gameplay Systems drafts before restoring a version."
                    .into(),
            );
        }
        self.require_resolved_module_tools("restoring a version")
            .err()
    }

    pub(super) fn saved_versions(&mut self, ui: &mut egui::Ui, store: &CheckpointStore) {
        match store.recent(30) {
            Ok(scan) => {
                let blocker = self.checkpoint_restore_blocker();
                for entry in scan.entries.iter().rev() {
                    ui.horizontal_wrapped(|ui| {
                        ui.label(format!("{} · {}", entry.id, entry.label));
                        if ui
                            .add_enabled(blocker.is_none(), egui::Button::new("Restore"))
                            .on_disabled_hover_text(blocker.as_deref().unwrap_or_default())
                            .clicked()
                        {
                            if let Err(error) =
                                self.validate_asset_restore(&entry.document).and_then(|_| {
                                    self.validate_candidate(
                                        &entry.document,
                                        self.can_author_engine(),
                                    )
                                })
                            {
                                self.status = error;
                                return;
                            }
                            self.flush_history();
                            self.history.record("Restore version", &entry.document);
                            self.prune_asset_history();
                            self.restore_document(entry.document.clone());
                        }
                    });
                }
                for error in scan.errors {
                    ui.colored_label(Color32::from_rgb(246, 134, 130), error);
                }
            }
            Err(error) => {
                ui.colored_label(Color32::from_rgb(246, 134, 130), error);
            }
        }
    }

    pub(super) fn history_panel(&mut self, ui: &mut egui::Ui) {
        ui.heading("Project history");
        ui.label("History covers graph content, sources, parameters and graph positions. Personal workspaces and simulation state are separate.");
        ui.label(format!(
            "Step {} / {} · Undo/Redo: Edit menu or Ctrl+Z / Ctrl+Shift+Z",
            self.history.cursor(),
            self.history.entries().len().saturating_sub(1)
        ));
        let home = PathBuf::from(&self.path)
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or_else(|| std::path::Path::new("."))
            .to_path_buf();
        let store = CheckpointStore::new(home.join(".history"));
        ui.horizontal_wrapped(|ui| {
            ui.text_edit_singleline(&mut self.checkpoint_label);
            if ui.button("Save checkpoint").clicked() {
                self.flush_history();
                match store.save(&self.checkpoint_label, &self.document) {
                    Ok(saved) => self.status = format!("Version {} saved", saved.id),
                    Err(error) => self.status = error,
                }
            }
        });
        egui::CollapsingHeader::new("Saved versions").show(ui, |ui| {
            self.saved_versions(ui, &store);
        });
        ui.separator();
        ui.heading("Compare and merge files");
        ui.horizontal_wrapped(|ui| {
            ui.label("Common base version");
            ui.text_edit_singleline(&mut self.merge_base);
        });
        ui.horizontal_wrapped(|ui| {
            ui.label("Another contributor's modified file");
            ui.text_edit_singleline(&mut self.merge_theirs);
        });
        ui.horizontal_wrapped(|ui| {
            if ui.button("Compare with current project").clicked() {
                match project::open(&PathBuf::from(&self.merge_base))
                    .and_then(|base| diff_documents(&base, &self.document))
                {
                    Ok(changes) => {
                        self.diff_text = changes
                            .iter()
                            .map(|c| format!("{} {}", c.kind, c.path))
                            .collect::<Vec<_>>()
                            .join("\n")
                    }
                    Err(error) => self.status = error,
                }
            }
            let prepare = ui.button("Prepare merge");
            #[cfg(feature = "verification")]
            {
                self.merge_capture.prepare = Some(prepare.rect);
            }
            if prepare.clicked()
                && let Err(error) = self.prepare_merge()
            {
                self.status = error;
            }
        });
        egui::ScrollArea::vertical().show(ui, |ui| {
            if !self.diff_text.is_empty() {
                ui.label(RichText::new(&self.diff_text).monospace());
            }
            let mut choice = None;
            if let Some(result) = &self.merge_result {
                for (index, conflict) in result.result.conflicts.iter().enumerate() {
                    egui::CollapsingHeader::new(format!("Conflict {}", conflict.path))
                        .default_open(true)
                        .show(ui, |ui| {
                            ui.label(format!(
                                "Base: {}",
                                conflict
                                    .base
                                    .as_ref()
                                    .map(ToString::to_string)
                                    .unwrap_or_else(|| "Missing".into())
                            ));
                            ui.label(format!(
                                "Current: {}",
                                conflict
                                    .ours
                                    .as_ref()
                                    .map(ToString::to_string)
                                    .unwrap_or_else(|| "Missing".into())
                            ));
                            ui.label(format!(
                                "Other: {}",
                                conflict
                                    .theirs
                                    .as_ref()
                                    .map(ToString::to_string)
                                    .unwrap_or_else(|| "Missing".into())
                            ));
                            ui.horizontal_wrapped(|ui| {
                                if ui.button("Keep current").clicked() {
                                    choice = Some((index, ConflictChoice::Ours));
                                }
                                let take_other = ui.button("Take other");
                                #[cfg(feature = "verification")]
                                {
                                    self.merge_capture.take_other = Some(take_other.rect);
                                }
                                if take_other.clicked() {
                                    choice = Some((index, ConflictChoice::Theirs));
                                }
                                if ui.button("Use base").clicked() {
                                    choice = Some((index, ConflictChoice::Base));
                                }
                            });
                        });
                }
            }
            if let Some((index, choice)) = choice
                && let Some(result) = &mut self.merge_result
                && let Err(error) = result.result.resolve(index, choice)
            {
                self.status = error;
            }
            let resolved = self
                .merge_result
                .as_ref()
                .is_some_and(|prepared| prepared.result.is_resolved());
            let apply = ui.add_enabled(
                resolved && !self.json_dirty && !self.game_workbench.has_graph_draft(),
                egui::Button::new("Apply merged project"),
            );
            #[cfg(feature = "verification")]
            {
                self.merge_capture.apply = Some(apply.rect);
            }
            if apply.clicked()
                && let Err(error) = self.apply_prepared_merge()
            {
                self.status = error;
            }
            if ui.button("Save result with conflicts").clicked()
                && let Some(result) = &self.merge_result
            {
                let path = home.join(format!(
                    "merge-{}.json",
                    std::time::SystemTime::now()
                        .duration_since(std::time::UNIX_EPOCH)
                        .unwrap_or_default()
                        .as_millis()
                ));
                self.status = match result.result.save(&path) {
                    Ok(()) => format!("Saved {}", path.display()),
                    Err(error) => error,
                };
            }
        });
    }
}

/// Existing source references define navigation; opening never rewrites a pass.
fn shader_consumers(graph: &module_engine_core::Graph, source: &str) -> Vec<(Vec<usize>, String)> {
    fn walk(
        graph: &module_engine_core::Graph,
        source: &str,
        path: &mut Vec<usize>,
        labels: &mut Vec<String>,
        out: &mut Vec<(Vec<usize>, String)>,
    ) {
        if graph.nodes.iter().any(|node| {
            node.params
                .get("source_id")
                .and_then(serde_json::Value::as_str)
                == Some(source)
                && node.module == "gpu.custom"
        }) {
            out.push((path.clone(), labels.join(" / ")));
        }
        for (index, node) in graph.nodes.iter().enumerate() {
            if let Some(sub) = node.subgraph.as_deref() {
                path.push(index);
                labels.push(node.label.clone());
                walk(sub, source, path, labels, out);
                labels.pop();
                path.pop();
            }
        }
    }
    let mut result = vec![];
    walk(
        graph,
        source,
        &mut vec![],
        &mut vec!["Root".into()],
        &mut result,
    );
    result
}
