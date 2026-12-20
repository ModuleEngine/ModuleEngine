//! Checked changes to the existing Engine module library, separate from requests.
use super::{Editor, EditorType, GraphDocument, egui};
use module_engine_core::{CapabilityDependencyKind, CapabilityKind, CapabilityRecord};
use module_engine_project::EngineProfile;

#[derive(Default)]
pub(super) struct CompositionEdit {
    prepared: Option<PreparedComposition>,
    error: Option<String>,
    error_module: Option<String>,
}

struct PreparedComposition {
    before: GraphDocument,
    candidate: GraphDocument,
    instance: u64,
    revision: u64,
    path: String,
    module: String,
    include: bool,
}

impl Editor {
    fn composition_edit_allowed(&self) -> Result<(), String> {
        if !self.can_author_engine() {
            return Err(
                "Changing the Engine library requires Full with complete matching sources".into(),
            );
        }
        if self.playing || self.game_workbench.is_play_session() {
            return Err("Stop Play before changing the Engine library".into());
        }
        if self.workflow.blocks_document_edits()
            || self.json_dirty
            || self.node_drafts.has_pending()
            || self.has_module_tool_drafts()
            || self.game_workbench.has_graph_draft()
            || self.game_workbench.has_inspector_drafts()
            || self.scene_gesture_before.is_some()
        {
            return Err("Apply or explicitly discard authoring drafts and finish the current operation before changing composition".into());
        }
        Ok(())
    }

    /// The preparation owns no files, runtime or history. Even a failed new
    /// preparation invalidates the previous candidate.
    pub(super) fn prepare_composition(
        &mut self,
        module: &str,
        include: bool,
    ) -> Result<(), String> {
        self.composition_edit.prepared = None;
        self.composition_edit.error = None;
        self.composition_edit.error_module = Some(module.into());
        self.composition_edit_allowed()?;
        self.distribution
            .as_ref()
            .ok_or("No checked Full installation")?
            .validate_current_full_sources(&self.document)?;
        let backend = &self
            .distribution
            .as_ref()
            .ok_or("No checked Full installation")?
            .package_root;
        let composition = crate::host::composition_at(backend)?;
        let previous = EngineProfile::from_document(&self.document)?;
        previous.validate_with_sdk(
            &self.document,
            &composition,
            Some(&module_engine_core::SdkIdentity::current()),
        )?;
        let version = composition.module_version(module).ok_or_else(|| format!("'{module}' is not an installed module contract; native services and helper libraries cannot be removed here"))?;
        if previous.blueprint.available_modules.contains(module) == include {
            return Err(format!(
                "Engine library already {} '{module}'",
                if include { "includes" } else { "excludes" }
            ));
        }
        let mut candidate = self.document.clone();
        let mut blueprint = previous.blueprint.clone();
        if include {
            blueprint.available_modules.insert(module.into());
        } else {
            // An explicit feature selection can be inactivated, but connected
            // graph nodes, scheduled consumers and their dependencies cannot.
            candidate.engine.enabled_modules.remove(module);
            module_engine_core::reconcile_properties(&mut candidate, &self.registry)?;
            let services = module_engine_player::service_registry_at(
                self.project_asset_root().join(".user/editor-play-state"),
            )?;
            let inventory = module_engine_player::capabilities::capability_inventory(
                &candidate,
                &composition,
                &services,
            );
            if !inventory.diagnostics.is_empty() {
                return Err(format!(
                    "Removal is not proven safe: {}",
                    inventory.diagnostics.join("; ")
                ));
            }
            let mut consumers = vec![];
            if let Some(game) = &candidate.game {
                for stage in &game.execution.stages {
                    for node in &stage.nodes {
                        if node.module == module {
                            consumers.push(format!(
                                "scheduled node '{}' in '{}' ({module})",
                                node.id, stage.name
                            ));
                        }
                    }
                }
            }
            if let Some(provider) = inventory.records.iter().find(|r| r.id == module) {
                for (consumer, relation) in
                    module_engine_player::capabilities::capability_consumers(&inventory, provider)
                {
                    if matches!(
                        relation,
                        CapabilityDependencyKind::ActiveModule | CapabilityDependencyKind::Library
                    ) && consumer.participation.value != Some(false)
                    {
                        consumers.push(format!(
                            "{} ({}, participation {:?})",
                            consumer.metadata.label, consumer.id, consumer.participation.value
                        ));
                    }
                }
            }
            if composition
                .required_contracts(&candidate)?
                .module_versions
                .contains_key(module)
                && consumers.is_empty()
            {
                consumers.push(format!(
                    "the connected graph or active component contract '{module}'"
                ));
            }
            for node in &blueprint.default_execution.stages {
                for system in &node.nodes {
                    if system.module == module {
                        consumers.push(format!(
                            "Engine default schedule node '{}' in '{}'",
                            system.id, node.name
                        ));
                    }
                }
            }
            if !consumers.is_empty() {
                let mut requests = vec![];
                if let Some(game) = &candidate.game {
                    for contribution in composition
                        .systems
                        .active_game_contributions(&game.execution)
                    {
                        if contribution
                            .activation_modules
                            .iter()
                            .any(|id| id == module)
                        {
                            for request in (contribution.service_requests)(game)? {
                                requests.push(format!("{} -> {}", contribution.id, request.id));
                            }
                        }
                    }
                }
                let service_note = if requests.is_empty() {
                    String::new()
                } else {
                    format!(" Service requests: {}.", requests.join(", "))
                };
                return Err(format!(
                    "Cannot remove '{module}': used by {}. Remove or disconnect the listed consumer first, then try again.{service_note}",
                    consumers.join("; "),
                ));
            }
            blueprint.available_modules.remove(module);
            blueprint.engine.enabled_modules.remove(module);
        }
        let next_version = previous
            .identity
            .version
            .parse::<u64>()
            .ok()
            .and_then(|v| v.checked_add(1))
            .map_or_else(
                || format!("{}.1", previous.identity.version),
                |v| v.to_string(),
            );
        let mut selected = EngineProfile::new(&previous.identity.id, next_version, blueprint)?;
        if previous
            .document_value()?
            .get("post_effect_package_schema")
            .is_some()
        {
            selected = selected.with_post_effect_package_reader();
        }
        if previous.has_world_store_binding() {
            selected = selected.with_world_store_reader()?;
        }
        // Change only profile identity and, for a newly offered module, its exact
        // pin. Inactive schema/state pins and the saved SDK are never recaptured.
        let lock = candidate
            .engine_lock
            .as_ref()
            .ok_or("No exact Engine lock")?
            .bind_provider(
                &previous.identity,
                selected.identity.clone(),
                &mut candidate.module_versions,
                module,
                version,
            )?;
        candidate.engine_profile = Some(selected.document_value()?);
        candidate.engine_lock = Some(lock);
        selected.validate_with_sdk(
            &candidate,
            &composition,
            Some(&module_engine_core::SdkIdentity::current()),
        )?;
        module_engine_core::validate_settings(&candidate, &self.registry)?;
        self.validate_candidate(&candidate, true)?;
        self.composition_edit.prepared = Some(PreparedComposition {
            before: self.document.clone(),
            candidate,
            instance: self.module_document_instance,
            revision: self.document_revision,
            path: self.path.clone(),
            module: module.into(),
            include,
        });
        Ok(())
    }

    pub(super) fn apply_composition(&mut self) -> Result<(), String> {
        self.composition_edit_allowed()?;
        self.distribution
            .as_ref()
            .ok_or("No checked Full installation")?
            .validate_current_full_sources(&self.document)?;
        let prepared = self
            .composition_edit
            .prepared
            .as_ref()
            .ok_or("Prepare a composition change first")?;
        if prepared.instance != self.module_document_instance
            || prepared.revision != self.document_revision
            || prepared.path != self.path
            || prepared.before != self.document
        {
            return Err(
                "Prepared composition is stale. Prepare again for the current document.".into(),
            );
        }
        let candidate = prepared.candidate.clone();
        let before = prepared.before.clone();
        // Includes profile/lock and source rights revalidation at publication.
        self.validate_candidate(&candidate, true)?;
        let backend = &self
            .distribution
            .as_ref()
            .ok_or("No Full installation")?
            .package_root;
        crate::engine_profiles::validate(&candidate, backend)?;
        self.commit_scene_document_with_mode(candidate, "Change Engine library", true)?;
        self.history.record("Before Engine library change", &before);
        self.history.record("Change Engine library", &self.document);
        self.prune_asset_history();
        self.history_dirty = false;
        self.composition_edit = Default::default();
        self.status = "Engine library changed as one Undo step. Save Project to store it; installed native code is unchanged.".into();
        Ok(())
    }

    #[cfg(feature = "verification")]
    pub(super) fn composition_state(&self) -> serde_json::Value {
        serde_json::json!({"error":self.composition_edit.error,
            "pending":self.composition_edit.prepared.is_some(),
            "error_module":self.composition_edit.error_module,
            "prepared_module":self.composition_edit.prepared.as_ref().map(|prepared| &prepared.module),
            "document_revision":self.document_revision,
            "instance":self.module_document_instance,
            "can_author_engine":self.can_author_engine()})
    }

    pub(super) fn composition_controls(&mut self, ui: &mut egui::Ui, record: &CapabilityRecord) {
        ui.separator();
        ui.strong("Engine library");
        if matches!(
            record.metadata.kind,
            CapabilityKind::Service
                | CapabilityKind::Library
                | CapabilityKind::HostContribution
                | CapabilityKind::EditorTool
        ) {
            ui.small("Native installation capability. This does not uninstall native code. To change the offered event capability, select its executable system in Capabilities (for example ARPG sound events).");
            if record.metadata.kind == CapabilityKind::Service
                && ui
                    .button("Edit service request in Gameplay Systems")
                    .clicked()
            {
                self.overview_navigation = Some(super::engine_overview::OverviewTarget::Window(
                    EditorType::GameSystems,
                ));
            }
            return;
        }
        let profile = EngineProfile::from_document(&self.document);
        let included = profile
            .as_ref()
            .is_ok_and(|p| p.blueprint.available_modules.contains(&record.id));
        ui.small("Changes the current project's offered module contracts, not the installed Editor or the Play copy. Inactivation keeps authored values and exact inactive pins.");
        let allowed = self
            .composition_edit_allowed()
            .and_then(|_| profile.as_ref().map(|_| ()).map_err(Clone::clone));
        let label = if included {
            "Prepare removal"
        } else {
            "Prepare addition"
        };
        let response = ui.add_enabled(allowed.is_ok(), egui::Button::new(label));
        #[cfg(feature = "verification")]
        if record.id == "game.audio" {
            self.composition_capture
                .control(if included { "remove" } else { "add" }, &response);
        }
        if response.clicked()
            && let Err(error) = self.prepare_composition(&record.id, !included)
        {
            self.composition_edit.error = Some(error);
        }
        if let Err(reason) = allowed {
            response.on_disabled_hover_text(&reason);
            ui.small(reason);
        }
        if self.composition_edit.error_module.as_deref() == Some(record.id.as_str())
            && let Some(error) = &self.composition_edit.error
        {
            ui.colored_label(egui::Color32::LIGHT_RED, error);
        }
        if let Some(prepared) = self
            .composition_edit
            .prepared
            .as_ref()
            .filter(|prepared| prepared.module == record.id)
        {
            ui.label(format!(
                "Prepared: {} '{}' in this project's Engine library. No files written.",
                if prepared.include {
                    "include"
                } else {
                    "remove"
                },
                prepared.module
            ));
            ui.small("The graph, authored cue resources and unrelated values are retained. Apply requires the same document revision and checked Full rights.");
            let apply = ui.button("Apply composition");
            #[cfg(feature = "verification")]
            self.composition_capture.control("apply", &apply);
            if apply.clicked()
                && let Err(error) = self.apply_composition()
            {
                self.composition_edit.error = Some(error);
            }
            let cancel = ui.button("Cancel composition");
            #[cfg(feature = "verification")]
            self.composition_capture.control("cancel", &cancel);
            if cancel.clicked() {
                self.composition_edit = Default::default();
            }
        }
    }
}
#[cfg(test)]
mod tests {
    use super::super::editor_workflow::workflow_tests::Fixture;
    use super::*;
    use serde_json::json;

    fn remove_audio_request(editor: &mut Editor) {
        let mut candidate = editor.document.clone();
        let game = candidate.game.as_mut().unwrap();
        let ids = game
            .execution
            .stages
            .iter()
            .flat_map(|stage| &stage.nodes)
            .filter(|node| node.module == "game.audio")
            .map(|node| node.id.clone())
            .collect();
        crate::game_ui::remove_execution_nodes(&mut game.execution, &ids);
        // This is the production Delete-selected algorithm and the ordinary
        // document validation/acceptance boundary. The stock graph editor's
        // native Apply button is a separate interaction check.
        let before = editor.document.clone();
        editor
            .commit_scene_document_with_mode(candidate, "Remove audio request", true)
            .unwrap();
        editor.history.record("Before request removal", &before);
        editor
            .history
            .record("Remove audio request", &editor.document);
        editor.history_dirty = false;
    }

    #[test]
    fn composition_refusal_names_real_scheduled_consumer_and_preserves_files_history_and_requests()
    {
        let (fixture, mut editor) = Fixture::new(true);
        let before = editor.document.clone();
        let bytes = std::fs::read(&fixture.path).unwrap();
        let history = (editor.history.current_id(), editor.history.entries().len());
        let node = before
            .game
            .as_ref()
            .unwrap()
            .execution
            .stages
            .iter()
            .flat_map(|s| &s.nodes)
            .find(|n| n.module == "game.audio")
            .unwrap();
        let error = editor.prepare_composition("game.audio", false).unwrap_err();
        assert!(
            error.contains(&node.id) && error.contains("audio.wav"),
            "{error}"
        );
        assert_eq!(editor.document, before);
        assert_eq!(std::fs::read(&fixture.path).unwrap(), bytes);
        assert_eq!(
            (editor.history.current_id(), editor.history.entries().len()),
            history
        );
        assert!(editor.composition_edit.prepared.is_none());
    }

    #[test]
    fn composition_after_explicit_request_removal_is_atomic_reopenable_and_both_steps_undo_exactly()
    {
        let (fixture, mut editor) = Fixture::new(true);
        editor.document.legacy_archive.insert(
            "opaque-v052".into(),
            json!({"null":null,"nested":[{}, {"reference":"asset://unknown"}],"number":1.0}),
        );
        let original = editor.document.clone();
        let backend = editor.distribution.as_ref().unwrap().package_root.clone();
        let composition = crate::host::composition_at(&backend).unwrap();
        let requests_for = |document: &GraphDocument| {
            let game = document.game.as_ref().unwrap();
            composition
                .systems
                .active_game_contributions(&game.execution)
                .into_iter()
                .flat_map(|contribution| (contribution.service_requests)(game).unwrap())
                .collect::<Vec<_>>()
        };
        let before_requests = requests_for(&original);
        assert!(
            before_requests
                .iter()
                .any(|request| request.id == "audio.wav")
        );
        let empty_services = module_engine_host_services::HostServiceRegistry::new();
        let asset_paths = std::collections::BTreeMap::new();
        let service_context = module_engine_host_services::HostServiceContext {
            asset_root: &fixture.root,
            asset_paths: &asset_paths,
            resolve_relative: |_, _| Err("No factory may resolve an asset in this control".into()),
            retired: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
        };
        match empty_services.build(&before_requests, &service_context, true) {
            Err(error) => assert!(
                error.contains("audio.wav") && error.contains("not installed"),
                "{error}"
            ),
            Ok(_) => panic!("The active request must fail with no audio factory"),
        }
        let cues = original.game.as_ref().unwrap().audio_cues.clone();
        assert!(!cues.is_empty());
        remove_audio_request(&mut editor);
        let without_request = editor.document.clone();
        assert_eq!(without_request.game.as_ref().unwrap().audio_cues, cues);
        editor.prepare_composition("game.audio", false).unwrap();
        let pins = editor.document.module_versions.clone();
        let lock = editor.document.engine_lock.clone().unwrap();
        let file = std::fs::read(&fixture.path).unwrap();
        editor.apply_composition().unwrap();
        assert_eq!(
            std::fs::read(&fixture.path).unwrap(),
            file,
            "Apply only changes authored memory; Save is explicit"
        );
        assert_eq!(editor.document.module_versions, pins);
        let changed_lock = editor.document.engine_lock.as_ref().unwrap();
        assert_eq!(changed_lock.component_schemas, lock.component_schemas);
        assert_eq!(changed_lock.system_state_schemas, lock.system_state_schemas);
        assert_eq!(changed_lock.sdk, lock.sdk);
        assert_ne!(changed_lock.profile, lock.profile);
        assert_eq!(editor.document.legacy_archive, original.legacy_archive);
        assert_eq!(editor.document.game.as_ref().unwrap().audio_cues, cues);
        assert!(
            !EngineProfile::from_document(&editor.document)
                .unwrap()
                .blueprint
                .available_modules
                .contains("game.audio")
        );
        let after_requests = requests_for(&editor.document);
        assert!(after_requests.is_empty());
        let active_services = empty_services
            .build(&after_requests, &service_context, true)
            .unwrap();
        assert_eq!(active_services.diagnostics(), json!({}));
        let game = editor.document.game.as_ref().unwrap();
        for contribution in composition
            .systems
            .active_game_contributions(&game.execution)
        {
            assert!(
                (contribution.service_requests)(game)
                    .unwrap()
                    .iter()
                    .all(|r| r.id != "audio.wav")
            );
        }
        let world_node = composition
            .modules
            .render_route(&editor.document)
            .unwrap()
            .world
            .id
            .clone();
        let mut host = crate::game_host::GameHost::build(
            editor.document.clone(),
            composition,
            module_engine_host::HostOptions {
                asset_root: fixture.root.clone(),
                backend_root: Some(backend.clone()),
                compile_root: None,
                render: module_engine_host::RenderMode::Headless { world_node },
                // Headless execution is separate from the enabled-registry
                // before/after request control above; it opens no endpoint.
                services: module_engine_host_services::HostServiceRegistry::new(),
                script_runtimes: module_engine_player::script_runtime_registry().unwrap(),
                services_enabled: true,
            },
            None,
        )
        .unwrap();
        host.step(1.0 / 60.0, &module_engine_core::GameInput::default())
            .unwrap();
        assert_eq!(host.services.diagnostics(), json!({}));
        crate::project::save(&fixture.path, &editor.document).unwrap();
        assert_eq!(
            crate::project::open(&fixture.path).unwrap(),
            editor.document
        );
        editor.undo();
        assert_eq!(
            serde_json::to_vec(&editor.document).unwrap(),
            serde_json::to_vec(&without_request).unwrap()
        );
        editor.undo();
        assert_eq!(
            serde_json::to_vec(&editor.document).unwrap(),
            serde_json::to_vec(&original).unwrap()
        );
    }

    #[test]
    fn composition_inactivation_archives_properties_and_preserves_unknown_payloads_on_reopen_and_undo()
     {
        let (fixture, mut editor) = Fixture::new(true);
        editor
            .document
            .engine
            .enabled_modules
            .insert("game.motion".into());
        module_engine_core::attach_component(
            &mut editor.document,
            &editor.registry,
            1,
            "game.motion",
        )
        .unwrap();
        editor
            .document
            .properties
            .active
            .components
            .get_mut(&1)
            .unwrap()
            .get_mut("game.motion")
            .unwrap()
            .insert("game.motion.speed".into(), json!(2.75));
        editor.document.properties.inactive.global.insert(
            "unknown.v052".into(),
            json!({"opaque":[null,{},1.0],"ref":"asset://unknown"}),
        );
        let before = editor.document.clone();
        editor.prepare_composition("game.motion", false).unwrap();
        editor.apply_composition().unwrap();
        assert!(
            !editor
                .document
                .engine
                .enabled_modules
                .contains("game.motion")
        );
        assert_eq!(
            editor.document.properties.inactive.components[&1]["game.motion"]["game.motion.speed"],
            json!(2.75)
        );
        assert_eq!(
            editor.document.properties.inactive.global["unknown.v052"],
            before.properties.inactive.global["unknown.v052"]
        );
        crate::project::save(&fixture.path, &editor.document).unwrap();
        assert_eq!(
            crate::project::open(&fixture.path).unwrap(),
            editor.document
        );
        let disabled = editor.document.clone();
        let file = std::fs::read(&fixture.path).unwrap();
        let history = (editor.history.current_id(), editor.history.entries().len());
        let revision = editor.document_revision;
        // This is the same candidate and publication route as the ordinary
        // Engine Exposure -> Participating feature modules checkbox.
        let mut forbidden = disabled.clone();
        forbidden
            .engine
            .enabled_modules
            .insert("game.motion".into());
        assert!(!editor.commit_properties(forbidden, true));
        assert!(
            editor.status.contains("game.motion") && editor.status.contains("does not provide"),
            "{}",
            editor.status
        );
        assert_eq!(editor.document, disabled);
        assert_eq!(
            editor.document.properties.inactive,
            disabled.properties.inactive
        );
        assert_eq!(
            (editor.history.current_id(), editor.history.entries().len()),
            history
        );
        assert_eq!(editor.document_revision, revision);
        assert_eq!(std::fs::read(&fixture.path).unwrap(), file);
        editor.undo();
        assert_eq!(
            serde_json::to_vec(&editor.document).unwrap(),
            serde_json::to_vec(&before).unwrap()
        );
    }

    #[test]
    fn composition_cancel_failed_reprepare_stale_and_play_refusals_do_not_publish() {
        let (fixture, mut editor) = Fixture::new(true);
        remove_audio_request(&mut editor);
        editor.prepare_composition("game.audio", false).unwrap();
        let before = editor.document.clone();
        let history = editor.history.entries().len();
        editor.composition_edit = Default::default();
        assert!(editor.apply_composition().is_err());
        assert_eq!(editor.document, before);
        assert_eq!(editor.history.entries().len(), history);
        editor.prepare_composition("game.audio", false).unwrap();
        assert!(editor.prepare_composition("not-installed", false).is_err());
        assert!(editor.composition_edit.prepared.is_none());
        editor.prepare_composition("game.audio", false).unwrap();
        editor.path = fixture
            .root
            .join("save-as.json")
            .to_string_lossy()
            .into_owned();
        let bytes = std::fs::read(&fixture.path).unwrap();
        assert!(editor.apply_composition().unwrap_err().contains("stale"));
        assert_eq!(editor.document, before);
        assert_eq!(std::fs::read(&fixture.path).unwrap(), bytes);
        editor.path = fixture.path.to_string_lossy().into_owned();
        editor.prepare_composition("game.audio", false).unwrap();
        editor.changed(false);
        assert!(editor.apply_composition().unwrap_err().contains("stale"));
        editor.prepare_composition("game.audio", false).unwrap();
        editor.playing = true;
        assert!(
            editor
                .apply_composition()
                .unwrap_err()
                .contains("Stop Play")
        );
        assert_eq!(editor.document, before);
    }

    #[test]
    fn composition_team_cannot_apply_prepared_full_candidate_or_remove_module() {
        let (_fixture, mut editor) = Fixture::new(true);
        remove_audio_request(&mut editor);
        editor.prepare_composition("game.audio", false).unwrap();
        let before = editor.document.clone();
        editor.distribution.as_mut().unwrap().profile =
            crate::distribution::DistributionProfile::Team;
        assert!(editor.apply_composition().unwrap_err().contains("Full"));
        assert!(
            editor
                .prepare_composition("game.audio", false)
                .unwrap_err()
                .contains("Full")
        );
        assert_eq!(editor.document, before);
    }

    fn graph_frame(
        editor: &mut Editor,
        context: &egui::Context,
        events: Vec<egui::Event>,
    ) -> egui::Pos2 {
        let output = context.run_ui(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(1600., 1000.),
                )),
                focused: true,
                events,
                ..Default::default()
            },
            |ui| editor.game_systems_panel(ui),
        );
        let position = output
            .shapes
            .iter()
            .find_map(|shape| match &shape.shape {
                egui::Shape::Text(text) if text.galley.text() == "Apply graph draft" => {
                    Some(text.pos + text.galley.size() * 0.5)
                }
                _ => None,
            })
            .expect("The real Apply graph draft button is visible");
        output.drop_without_applying_deltas();
        position
    }

    fn click_graph_apply(editor: &mut Editor) {
        let context = egui::Context::default();
        let position = graph_frame(editor, &context, vec![]);
        graph_frame(
            editor,
            &context,
            vec![
                egui::Event::PointerMoved(position),
                egui::Event::PointerButton {
                    pos: position,
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    modifiers: Default::default(),
                },
                egui::Event::PointerButton {
                    pos: position,
                    button: egui::PointerButton::Primary,
                    pressed: false,
                    modifiers: Default::default(),
                },
            ],
        );
    }

    #[test]
    fn composition_actual_graph_apply_removes_request_and_undo_restores_exact_document() {
        let (fixture, mut editor) = Fixture::new(true);
        editor.document.legacy_archive.insert(
            "opaque-v052".into(),
            json!({"nested":[null,{}],"ref":"asset://kept"}),
        );
        let original = editor.document.clone();
        editor.history.record("Author opaque data", &original);
        let file = std::fs::read(&fixture.path).unwrap();
        let mut draft = original.game.as_ref().unwrap().execution.clone();
        let ids = draft
            .stages
            .iter()
            .flat_map(|stage| &stage.nodes)
            .filter(|node| node.module == "game.audio")
            .map(|node| node.id.clone())
            .collect();
        crate::game_ui::remove_execution_nodes(&mut draft, &ids);
        editor
            .game_workbench
            .stage_execution_draft_for_test(&original, draft.clone());
        // Synchronous acceptance prepares the real host before publication.
        // The removed audio request makes this route endpoint-free.
        editor.game_workbench.set_deferred_preparation(false);
        click_graph_apply(&mut editor);
        assert_eq!(
            editor.document.game.as_ref().unwrap().execution,
            draft,
            "{:?}",
            editor.game_workbench.error
        );
        assert_eq!(
            editor.document.game.as_ref().unwrap().audio_cues,
            original.game.as_ref().unwrap().audio_cues
        );
        assert_eq!(std::fs::read(&fixture.path).unwrap(), file);
        assert!(!editor.game_workbench.has_graph_draft());
        editor.undo();
        assert_eq!(
            serde_json::to_vec(&editor.document).unwrap(),
            serde_json::to_vec(&original).unwrap()
        );
    }

    #[test]
    fn composition_actual_deferred_graph_apply_cannot_restore_excluded_module_or_change_history() {
        let (fixture, mut editor) = Fixture::new(true);
        let active_execution = editor.document.game.as_ref().unwrap().execution.clone();
        remove_audio_request(&mut editor);
        editor.prepare_composition("game.audio", false).unwrap();
        editor.apply_composition().unwrap();
        let before = editor.document.clone();
        let file = std::fs::read(&fixture.path).unwrap();
        let history = (editor.history.current_id(), editor.history.entries().len());
        let revision = editor.document_revision;
        editor
            .game_workbench
            .stage_execution_draft_for_test(&before, active_execution);
        editor.game_workbench.set_deferred_preparation(true);
        click_graph_apply(&mut editor);
        assert_eq!(editor.document, before);
        assert_eq!(std::fs::read(&fixture.path).unwrap(), file);
        assert_eq!(
            (editor.history.current_id(), editor.history.entries().len()),
            history
        );
        assert_eq!(editor.document_revision, revision);
        assert!(editor.game_workbench.has_graph_draft());
        let error = editor.game_workbench.error.as_deref().unwrap();
        assert!(
            error.contains("game.audio") && error.contains("does not provide"),
            "{error}"
        );
    }

    #[test]
    fn composition_rechecks_missing_full_source_at_prepare_and_apply_without_publishing() {
        let (fixture, mut editor) = Fixture::new(true);
        remove_audio_request(&mut editor);
        editor.prepare_composition("game.audio", false).unwrap();
        let before = editor.document.clone();
        let history = (editor.history.current_id(), editor.history.entries().len());
        let file = std::fs::read(&fixture.path).unwrap();
        let source = editor
            .distribution
            .as_ref()
            .unwrap()
            .package_root
            .join("crates/engine-core/src/lib.rs");
        let source_bytes = std::fs::read(&source).unwrap();
        std::fs::remove_file(&source).unwrap();
        assert!(
            editor.can_author_engine(),
            "The old source status remains cached, so the boundary must recheck"
        );
        let error = editor.apply_composition().unwrap_err();
        assert!(error.contains("Full sources are incomplete"), "{error}");
        assert_eq!(editor.document, before);
        assert_eq!(std::fs::read(&fixture.path).unwrap(), file);
        assert_eq!(
            (editor.history.current_id(), editor.history.entries().len()),
            history
        );
        assert!(
            editor
                .prepare_composition("game.audio", false)
                .unwrap_err()
                .contains("Full sources are incomplete")
        );
        assert!(editor.composition_edit.prepared.is_none());
        std::fs::write(&source, &source_bytes).unwrap();
        assert_eq!(std::fs::read(&source).unwrap(), source_bytes);
        editor.prepare_composition("game.audio", false).unwrap();
        editor.apply_composition().unwrap();
        assert!(
            !EngineProfile::from_document(&editor.document)
                .unwrap()
                .blueprint
                .available_modules
                .contains("game.audio")
        );
        assert_eq!(std::fs::read(&fixture.path).unwrap(), file);
    }

    #[test]
    fn composition_allows_full_source_edits_but_rejects_changed_package_profile() {
        let (fixture, mut editor) = Fixture::new(true);
        remove_audio_request(&mut editor);
        let root = editor.distribution.as_ref().unwrap().package_root.clone();
        let source = root.join("crates/engine-core/src/lib.rs");
        let mut bytes = std::fs::read(&source).unwrap();
        bytes.extend_from_slice(b"\n// Deliberate permitted Full source edit.\n");
        std::fs::write(&source, bytes).unwrap();
        editor.prepare_composition("game.audio", false).unwrap();
        editor.apply_composition().unwrap();
        editor.prepare_composition("game.audio", true).unwrap();
        let before = editor.document.clone();
        let file = std::fs::read(&fixture.path).unwrap();
        let mut manifest = crate::distribution::read_manifest(&root).unwrap();
        manifest.profile = crate::distribution::DistributionProfile::Team;
        std::fs::write(
            root.join(".module-engine-package.json"),
            serde_json::to_vec(&manifest).unwrap(),
        )
        .unwrap();
        assert!(
            editor
                .apply_composition()
                .unwrap_err()
                .contains("Full package")
        );
        assert!(
            editor
                .prepare_composition("game.audio", true)
                .unwrap_err()
                .contains("Full package")
        );
        assert_eq!(editor.document, before);
        assert_eq!(std::fs::read(&fixture.path).unwrap(), file);
    }

    fn composition_frame(
        editor: &mut Editor,
        context: &egui::Context,
        record: &CapabilityRecord,
        events: Vec<egui::Event>,
    ) -> Vec<(String, egui::Pos2)> {
        let output = context.run_ui(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(1000., 900.),
                )),
                focused: true,
                events,
                ..Default::default()
            },
            |ui| editor.composition_controls(ui, record),
        );
        let text = output
            .shapes
            .iter()
            .filter_map(|shape| match &shape.shape {
                egui::Shape::Text(text) => Some((
                    text.galley.text().to_owned(),
                    text.pos + text.galley.size() * 0.5,
                )),
                _ => None,
            })
            .collect();
        output.drop_without_applying_deltas();
        text
    }

    #[test]
    fn composition_controls_keep_refusal_and_apply_bound_to_the_selected_module() {
        let (_fixture, mut editor) = Fixture::new(true);
        let backend = &editor.distribution.as_ref().unwrap().package_root;
        let composition = crate::host::composition_at(backend).unwrap();
        let services = module_engine_player::service_registry_at(
            editor.project_asset_root().join(".user/usage-control"),
        )
        .unwrap();
        let inventory = module_engine_player::capabilities::capability_inventory(
            &editor.document,
            &composition,
            &services,
        );
        let audio = inventory
            .records
            .iter()
            .find(|record| record.id == "game.audio")
            .unwrap();
        let other = inventory
            .records
            .iter()
            .find(|record| record.id == "world.ecs")
            .unwrap();
        let context = egui::Context::default();
        let controls = composition_frame(&mut editor, &context, audio, vec![]);
        let position = controls
            .iter()
            .find(|(text, _)| text == "Prepare removal")
            .unwrap()
            .1;
        composition_frame(
            &mut editor,
            &context,
            audio,
            vec![
                egui::Event::PointerMoved(position),
                egui::Event::PointerButton {
                    pos: position,
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    modifiers: Default::default(),
                },
                egui::Event::PointerButton {
                    pos: position,
                    button: egui::PointerButton::Primary,
                    pressed: false,
                    modifiers: Default::default(),
                },
            ],
        );
        let audio_text = composition_frame(&mut editor, &context, audio, vec![]);
        assert!(
            audio_text
                .iter()
                .any(|(text, _)| text.contains("Cannot remove 'game.audio'")
                    && text.contains("audio.wav"))
        );
        assert!(
            !audio_text
                .iter()
                .any(|(text, _)| text == "Open Gameplay Systems"),
            "Navigation remains owned by the standard Overview action"
        );
        let before = editor.document.clone();
        let other_text = composition_frame(&mut editor, &context, other, vec![]);
        assert!(
            !other_text
                .iter()
                .any(|(text, _)| text.contains("Cannot remove 'game.audio'"))
        );
        assert_eq!(editor.document, before);
        remove_audio_request(&mut editor);
        editor.prepare_composition("game.audio", false).unwrap();
        let before = editor.document.clone();
        let history = (editor.history.current_id(), editor.history.entries().len());
        let other_text = composition_frame(&mut editor, &context, other, vec![]);
        assert!(!other_text.iter().any(|(text, _)| matches!(
            text.as_str(),
            "Apply composition" | "Cancel composition"
        ) || text.starts_with("Prepared:")));
        let audio_text = composition_frame(&mut editor, &context, audio, vec![]);
        assert!(
            audio_text
                .iter()
                .any(|(text, _)| text == "Apply composition")
        );
        assert!(
            audio_text
                .iter()
                .any(|(text, _)| text == "Cancel composition")
        );
        assert_eq!(editor.document, before);
        assert_eq!(
            (editor.history.current_id(), editor.history.entries().len()),
            history
        );
        assert_eq!(
            editor.composition_edit.prepared.as_ref().unwrap().module,
            "game.audio"
        );
    }
}
