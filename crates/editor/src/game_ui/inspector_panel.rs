//! Inspector presentation and its object-scoped transient drafts.
//! Authored data is read-only; proposals are accepted by Editor through its existing guards.
use super::{
    ComponentEditorContext, GameWorkbench, TemplateDraft, apply_component_with_defaults,
    apply_raw_object, component_editor, component_origin, component_value, create_template,
    hierarchy_ui, inspector_drafts, link_template, reset_component,
};
use crate::app::editor_ui::ERROR;
use eframe::egui;
use module_engine_core::{
    ComponentRegistry, ComponentValidationContext, CompositionActivity, CompositionContext,
    GameEntity, GameProject, GraphDocument, Prefab,
};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
    sync::Arc,
};

#[derive(Default)]
pub(super) struct InspectorPanelState {
    pub(super) component_drafts: BTreeMap<String, Value>,
    pub(super) drafts: inspector_drafts::InspectorDrafts,
    pub(super) cache: Option<InspectorCache>,
    pub(super) advanced: String,
    pub(super) template_drafts: BTreeMap<String, TemplateDraft>,
    pub(super) template_name: String,
}

/// The document owner decides whether an Inspector edit is accepted. Keeping
/// these acknowledgements next to the candidate makes rejection a simple drop.
#[derive(Default)]
pub(crate) struct InspectorChanges {
    fields: Vec<(String, Option<Value>)>,
    raw: bool,
}

pub(super) struct InspectorSource {
    activity: CompositionActivity,
    manifest: module_engine_project::AssetManifest,
    resolved: Vec<GameEntity>,
    draft_schemas: BTreeMap<String, Value>,
    raw: Option<String>,
}

impl InspectorSource {
    #[cfg(test)]
    pub(super) fn has_raw_object(&self) -> bool {
        self.raw.is_some()
    }

    fn prepare(
        ui: &mut egui::Ui,
        document: &GraphDocument,
        game: &GameProject,
        composition: &CompositionContext,
        scene: &str,
        selected: Option<u64>,
    ) -> Result<Self, String> {
        let mut show_error = |error: String| {
            ui.colored_label(ERROR, &error);
            error
        };
        let activity = composition.activity(document).map_err(&mut show_error)?;
        let manifest = module_engine_project::AssetManifest::from_value(&document.asset_manifest)?;
        let asset_paths = manifest.asset_paths();
        let validation = ComponentValidationContext {
            scenes: &game.scenes,
            modules: &activity.modules,
            asset_paths: Some(&asset_paths),
            active_components: Some(&activity.components),
        };
        let resolved = game
            .resolve_scene_with_context(scene, &composition.systems, &validation)
            .map_err(show_error)?;
        let schemas = composition.systems.components();
        let raw = selected
            .and_then(|id| {
                game.scenes[scene]
                    .objects
                    .iter()
                    .find(|object| object.object.id == id)
            })
            .map(|object| {
                serde_json::to_string_pretty(&json!({
                    "components": object.components,
                    "overrides": object.overrides,
                    "references": object.references,
                }))
                .unwrap_or_default()
            });
        let draft_schemas = if raw.is_some() {
            activity
                .components
                .iter()
                .filter_map(|name| {
                    schemas
                        .schema(name)
                        .map(|schema| (name.clone(), serde_json::to_value(schema).unwrap()))
                })
                .collect()
        } else {
            BTreeMap::new()
        };
        Ok(Self {
            activity,
            manifest,
            resolved,
            draft_schemas,
            raw,
        })
    }
}

pub(super) struct InspectorCache {
    pub(super) revision: u64,
    pub(super) backend: PathBuf,
    pub(super) scene: String,
    pub(super) selected: Option<u64>,
    pub(super) prepared: Arc<(CompositionContext, InspectorSource)>,
}

impl GameWorkbench {
    #[cfg(any(test, feature = "verification"))]
    pub fn inspector_ui(&mut self, ui: &mut egui::Ui, document: &mut GraphDocument) -> bool {
        if let Some((game, changes)) = self.edit_inspector(ui, document, None) {
            let changed = document.game.as_ref() != Some(&game);
            document.game = Some(game);
            self.accept_inspector_changes(changes);
            return changed;
        }
        false
    }

    pub(crate) fn accept_inspector_changes(&mut self, changes: InspectorChanges) {
        for (name, value) in changes.fields {
            self.inspector
                .drafts
                .accept(&name, value, &mut self.inspector.component_drafts);
        }
        if changes.raw {
            self.inspector.drafts.accept_raw(&self.inspector.advanced);
        }
    }

    pub(crate) fn edit_inspector(
        &mut self,
        ui: &mut egui::Ui,
        document: &GraphDocument,
        revision: Option<u64>,
    ) -> Option<(GameProject, InspectorChanges)> {
        let Some(game) = document.game.as_ref() else {
            ui.label("No authored scene");
            return None;
        };
        self.normalize_selection(game);
        let backend = self.backend_root.as_deref().unwrap_or(Path::new("."));
        let prepared = match &self.inspector.cache {
            Some(cache)
                if revision == Some(cache.revision)
                    && backend == cache.backend
                    && self.scene == cache.scene
                    && self.selected == cache.selected =>
            {
                Arc::clone(&cache.prepared)
            }
            _ => {
                let composition = match crate::host::composition_at(backend) {
                    Ok(composition) => composition,
                    Err(error) => {
                        ui.colored_label(ERROR, &error);
                        self.error = Some(error);
                        return None;
                    }
                };
                let source = match InspectorSource::prepare(
                    ui,
                    document,
                    game,
                    &composition,
                    &self.scene,
                    self.selected,
                ) {
                    Ok(source) => source,
                    Err(error) => {
                        self.error = Some(error);
                        return None;
                    }
                };
                let prepared = Arc::new((composition, source));
                self.inspector.cache = revision.map(|revision| InspectorCache {
                    revision,
                    backend: backend.to_path_buf(),
                    scene: self.scene.clone(),
                    selected: self.selected,
                    prepared: Arc::clone(&prepared),
                });
                prepared
            }
        };
        let (composition, source) = &*prepared;
        self.draw_inspector(ui, game, composition, source)
    }

    #[cfg(test)]
    pub(super) fn inspector_ui_with_composition(
        &mut self,
        ui: &mut egui::Ui,
        document: &mut GraphDocument,
        composition: &CompositionContext,
    ) -> bool {
        let Some(game) = document.game.as_ref() else {
            ui.label("No authored scene");
            return false;
        };
        self.normalize_selection(game);
        let source = match InspectorSource::prepare(
            ui,
            document,
            game,
            composition,
            &self.scene,
            self.selected,
        ) {
            Ok(source) => source,
            Err(error) => {
                self.error = Some(error);
                return false;
            }
        };
        if let Some((game, changes)) = self.draw_inspector(ui, game, composition, &source) {
            let changed = document.game.as_ref() != Some(&game);
            document.game = Some(game);
            self.accept_inspector_changes(changes);
            return changed;
        }
        false
    }

    fn draw_inspector(
        &mut self,
        ui: &mut egui::Ui,
        original: &GameProject,
        composition: &CompositionContext,
        source: &InspectorSource,
    ) -> Option<(GameProject, InspectorChanges)> {
        // Edit only the selected object. A repaint must not duplicate unrelated
        // scenes or prefabs, or compare the whole project to discover a no-op.
        let mut game = std::borrow::Cow::Borrowed(original);
        let mut changes = InspectorChanges::default();
        let InspectorSource {
            activity,
            manifest,
            resolved,
            draft_schemas,
            raw,
        } = source;
        let active = &activity.components;
        let schemas = composition.systems.components();
        let fields = ComponentEditorContext {
            modules: &activity.modules,
            components: &activity.components,
            entities: resolved,
            manifest,
        };
        // Reserve a bottom draft summary instead of displacing the first fields.
        let footer_text = if self.has_inspector_drafts() {
            "Inspector drafts · unapplied"
        } else {
            "Inspector drafts · none"
        };
        let font = egui::TextStyle::Body.resolve(ui.style());
        let footer_width = ui
            .painter()
            .layout_no_wrap(footer_text.into(), font.clone(), egui::Color32::WHITE)
            .size()
            .x
            + ui.painter()
                .layout_no_wrap(
                    "Discard Inspector drafts".into(),
                    font,
                    egui::Color32::WHITE,
                )
                .size()
                .x
            + 2. * ui.spacing().button_padding.x
            + ui.spacing().item_spacing.x;
        let rows = if footer_width <= ui.available_width() {
            1.
        } else {
            2.
        };
        let footer_height =
            rows * crate::app::editor_ui::BUTTON_HEIGHT + rows * ui.spacing().item_spacing.y;
        if self.selected.is_none() {
            ui.label("Select an object in Scene or Hierarchy.");
        }
        if self.play_session {
            ui.label("Play · editing is available after Stop");
        }
        egui::ScrollArea::vertical()
            .id_salt("inspector-fields")
            .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysVisible)
            .min_scrolled_height(0.)
            .max_height((ui.available_height() - footer_height).max(0.))
            .show(ui,|ui|{
            if let Some(id) = self.selected
                && let Some(entity) = resolved.iter().find(|entity| entity.object.id == id)
                && let Some(scene) = original.scenes.get(&self.scene)
                && let Some(index) = scene.objects.iter().position(|object| object.object.id == id)
            {
                let templates = &original.prefabs;
                let attached = entity.components.keys().cloned().collect::<BTreeSet<_>>();
                let parents = scene.objects.iter().filter(|object| object.object.id != id).map(|object| object.object.id);
                let mut edited = scene.objects[index].clone();
                let object = &mut edited;
                let prefab = object.prefab.as_ref().and_then(|name| templates.get(name));
                let draft_base=entity.components.clone();
                self.inspector.drafts.activate((self.scene.clone(),id),draft_base,draft_schemas.clone(),raw.clone().unwrap_or_default(),&mut self.inspector.component_drafts,&mut self.inspector.advanced);
                ui.add_enabled_ui(!self.play_session,|ui|{
                    crate::app::editor_ui::section(ui,"Object");
                    ui.label(egui::RichText::new(hierarchy_ui::object_label(object)).strong());
                    ui.small(object.prefab.as_deref().map_or("Local object".into(),|name|format!("Linked template: {name}")));
                    crate::app::editor_ui::section(ui,"Transform");
                    ui.scope(|ui| {
                        ui.set_max_width(ui.available_width().min(720.));
                        for (name, values) in ComponentRegistry::TRANSFORM.fields_mut(&mut object.object.transform) {
                            let _ = transform_row(ui, name, values);
                        }
                    });
                    crate::app::ui_kit::labelled_control(ui, "Parent", crate::app::editor_ui::FORM_LABEL_WIDTH, |ui| {
                    egui::ComboBox::from_id_salt("object-parent").selected_text(object.object.parent.map_or("Root".into(),|parent|parent.to_string())).show_ui(ui,|ui|{
                        ui.selectable_value(&mut object.object.parent,None,"Root");for parent in parents{ui.selectable_value(&mut object.object.parent,Some(parent),parent.to_string());}
                    }).response
                    });
                    crate::app::ui_kit::labelled_control(ui, "Color", crate::app::editor_ui::FORM_LABEL_WIDTH, |ui| {
                    let mut color=entity.object.color;
                    let response=ui.color_edit_button_srgba_unmultiplied(&mut color);
                    if response.changed(){object.object.color=color;if let Some(base)=prefab{if color==base.color{object.overrides.remove("color");}else{object.overrides.insert("color".into(),json!(color));}}}
                    response
                    });
                    let before=object.prefab.clone();
                    crate::app::ui_kit::labelled_control(ui, "Template", crate::app::editor_ui::FORM_LABEL_WIDTH, |ui| {
                    egui::ComboBox::from_id_salt("object-prefab").selected_text(object.prefab.as_deref().unwrap_or("No template")).show_ui(ui,|ui|{
                        ui.selectable_value(&mut object.prefab,None,"No template");for name in templates.keys(){ui.selectable_value(&mut object.prefab,Some(name.clone()),name);}
                    }).response
                    });
                    if object.prefab!=before{link_template(object,entity,templates);}
                    crate::app::editor_ui::section(ui,"Components");
                    let visible=self.inspector.component_drafts.keys().filter(|name|active.contains(*name)&&schemas.schema(name).is_some()).cloned().collect::<Vec<_>>();
                    for name in visible{let schema=schemas.schema(&name).unwrap();ui.add_space(16.);ui.push_id(&name,|ui|{crate::app::ui_kit::collapsible_section(ui,&schema.label,true,|ui|{
                        ui.small(format!("{} · contract {}",schema.owner_module,schema.version));
                        ui.small(component_origin(object,prefab,&name));
                        let draft=self.inspector.component_drafts.get_mut(&name).unwrap();component_editor(ui,schema,draft,&attached,&fields);let value=draft.clone();
                        ui.horizontal_wrapped(|ui|{
                            let conflict=self.inspector.drafts.conflict(&name);
                            if conflict{ui.colored_label(ERROR,"Source changed. Discard this draft before editing the new version.");}
                            if ui.add_enabled(!conflict,egui::Button::new("Apply fields")).clicked()
                                && self.inspector.drafts.changed(&name,&self.inspector.component_drafts)
                            {
                                apply_component_with_defaults(object,prefab,&name,value,Some(&schema.defaults));
                                let accepted=schemas.resolve_component(&name,&component_value(object,prefab,&name));
                                changes.fields.push((name.clone(), Some(accepted)));
                            }
                            if ui.button("Discard fields").clicked(){let current=entity.components.get(&name).cloned();self.inspector.drafts.accept(&name,current,&mut self.inspector.component_drafts);}
                            if prefab.is_some_and(|prefab|prefab.components.contains_key(&name)){
                                if ui.button("Inherit defaults").clicked() {
                                    reset_component(object,prefab,&name);
                                    let accepted=schemas.resolve_component(&name,&component_value(object,prefab,&name));
                                    changes.fields.push((name.clone(), Some(accepted)));
                                }
                            } else if ui.button("Remove component").clicked() {
                                reset_component(object,prefab,&name);
                                changes.fields.push((name.clone(), None));
                            }
                        });
                        ui.small(if self.inspector.drafts.changed(&name,&self.inspector.component_drafts){"Local draft · not yet applied"}else{"Fields match authored values"});
                    });});}
                    egui::ComboBox::from_id_salt("add-game-component").selected_text("+ Component from active modules").show_ui(ui,|ui|{
                        for name in active{if let Some(schema)=schemas.schema(name)&&!self.inspector.component_drafts.contains_key(name)&&ui.button(&schema.label).clicked(){self.inspector.component_drafts.insert(name.clone(),schema.defaults.clone());}}
                    });
                    let hidden=entity.components.keys().filter(|name|!active.contains(*name)||schemas.schema(name).is_none()).count();if hidden>0{ui.label(format!("{hidden} inactive or unknown component records preserved; see Advanced"));}
                    crate::app::ui_kit::collapsible_section(ui,"Advanced: components / overrides / references",false,|ui|{
                        if self.inspector.drafts.raw_conflict(){ui.colored_label(ERROR,"Authored data changed; discard the raw draft before applying another version.");}
                        ui.add(egui::TextEdit::multiline(&mut self.inspector.advanced).code_editor().desired_rows(12).desired_width(f32::INFINITY));
                        if ui.add_enabled(!self.inspector.drafts.raw_conflict(),egui::Button::new("Apply raw JSON")).clicked() {
                            match apply_raw_object(object,&self.inspector.advanced) {
                                Ok(()) => changes.raw = true,
                                Err(error) => self.error = Some(error),
                            }
                        }
                    });
                });
                if active.contains("mesh")||active.contains("material"){crate::app::editor_ui::section(ui,"Model and material");self.asset_ui(ui,manifest,object,prefab,!self.play_session);}
                if active.contains("mesh"){self.animation_ui(ui,manifest,object,prefab,&composition.animation);}
                ui.add_enabled_ui(!self.play_session,|ui|{ui.horizontal_wrapped(|ui|{ui.label("New linked template");ui.text_edit_singleline(&mut self.inspector.template_name);});});
                if edited != scene.objects[index] {
                    game.to_mut().scenes.get_mut(&self.scene).unwrap().objects[index] = edited;
                }
                if ui.add_enabled(!self.play_session, egui::Button::new("Create template from selected")).clicked() {
                    match create_template(game.to_mut(), &self.scene, entity, &self.inspector.template_name) {
                        Ok(_) => self.inspector.template_name.clear(),
                        Err(error) => self.error = Some(error),
                    }
                }
                if let Some(name) = game.scenes[&self.scene].objects[index].prefab.as_ref()
                    && let Some(template) = game.prefabs.get(name)
                    && let Some(replacement) = self.linked_template_ui(ui, name, template, schemas, &fields)
                {
                    let key = name.clone();
                    game.to_mut().prefabs.insert(key, replacement);
                }
            }
        });
        let pending = self.has_inspector_drafts();
        ui.horizontal_wrapped(|ui| {
            ui.label(if pending {
                "Inspector drafts · unapplied"
            } else {
                "Inspector drafts · none"
            });
            if ui
                .add_enabled(pending, egui::Button::new("Discard Inspector drafts"))
                .clicked()
            {
                self.discard_inspector_drafts();
            }
        });
        // A formatting-only Apply or a reset to the inherited value can be
        // accepted without creating a new authored revision.
        let applied = changes.raw || !changes.fields.is_empty();
        match game {
            std::borrow::Cow::Borrowed(_) if !applied => None,
            std::borrow::Cow::Owned(ref value) if !applied && value == original => None,
            candidate => Some((candidate.into_owned(), changes)),
        }
    }

    fn linked_template_ui(
        &mut self,
        ui: &mut egui::Ui,
        name: &str,
        template: &Prefab,
        schemas: &ComponentRegistry,
        fields: &ComponentEditorContext<'_>,
    ) -> Option<Prefab> {
        let mut replacement = None;
        ui.collapsing(format!("Linked template source: {name}"), |ui| {
            let mut draft = self
                .inspector.template_drafts
                .remove(name)
                .filter(|draft| draft.value != *template)
                .unwrap_or_else(|| TemplateDraft {
                    base: template.clone(),
                    value: template.clone(),
                });
            let conflict = draft.base != *template;
            if conflict {
                ui.colored_label(ERROR, "Template source changed. Discard Inspector drafts before editing the new version.");
            }
            ui.add_enabled_ui(!self.play_session && !conflict, |ui| {
                ui.color_edit_button_srgba_unmultiplied(&mut draft.value.color);
                let attached = draft.value.components.keys().cloned().collect::<BTreeSet<_>>();
                for (component, value) in &mut draft.value.components {
                    if fields.components.contains(component) && let Some(schema) = schemas.schema(component) {
                        ui.push_id((name, component), |ui| {
                            ui.collapsing(&schema.label, |ui| {
                                let mut edited = schemas.resolve_component(component, value);
                                if component_editor(ui, schema, &mut edited, &attached, fields) {
                                    schemas.apply_component_edits(component, value, &edited);
                                }
                            });
                        });
                    }
                }
                if ui.add_enabled(draft.value != draft.base, egui::Button::new("Apply template defaults to instances")).clicked() {
                    replacement = Some(draft.value.clone());
                }
            });
            // The editor still has to validate and publish this candidate. Keep
            // the draft until the authored template actually accepts its value.
            if draft.value != draft.base {
                self.inspector.template_drafts.insert(name.to_owned(), draft);
            }
        });
        replacement
    }
}

// Keep all three axes aligned independently of a long field name or the
// scrollbar gutter. Units remain available in the field label's hover text.
pub(super) fn transform_row(
    ui: &mut egui::Ui,
    name: &str,
    values: &mut [f32; 3],
) -> [egui::Response; 3] {
    use crate::app::editor_ui as style;
    ui.push_id(name, |ui| {
        let narrow = ui.available_width() < 360.;
        let caption = if name == "Rotation (radians)" {
            "Rotation (rad)"
        } else {
            name
        };
        if narrow {
            ui.label(caption).on_hover_text(name);
        }
        let stacked = ui.available_width() < 180.;
        let layout = if stacked {
            egui::Layout::top_down(egui::Align::Min)
        } else {
            egui::Layout::left_to_right(egui::Align::Center)
        };
        // A horizontal layout centered in the whole scroll viewport would
        // reserve the entire remaining height just for the first row.
        let height = if stacked {
            3. * style::FIELD_HEIGHT + 2. * ui.spacing().item_spacing.y
        } else {
            style::FIELD_HEIGHT
        };
        ui.allocate_ui_with_layout(egui::vec2(ui.available_width(), height), layout, |ui| {
            if !narrow {
                ui.add_sized(
                    [style::FORM_LABEL_WIDTH, style::FIELD_HEIGHT],
                    egui::Label::new(egui::RichText::new(caption).color(style::SECONDARY))
                        .truncate(),
                )
                .on_hover_text(name);
            }
            let width = if stacked {
                ui.available_width().clamp(1., 160.)
            } else {
                ((ui.available_width() - 2. * ui.spacing().item_spacing.x) / 3.).clamp(1., 160.)
            };
            let [x, y, z] = values;
            [("X", x, 0), ("Y", y, 1), ("Z", z, 2)].map(|(axis, value, index)| {
                let response = ui
                    .add_sized(
                        [width, style::FIELD_HEIGHT],
                        egui::DragValue::new(value)
                            .speed(0.05)
                            .max_decimals(3)
                            .prefix(format!("{axis} ")),
                    )
                    .on_hover_text(format!("{name} · {axis}"));
                let stripe = egui::Rect::from_min_max(
                    response.rect.left_top() + egui::vec2(1., 3.),
                    response.rect.left_bottom() + egui::vec2(3., -3.),
                );
                ui.painter()
                    .rect_filled(stripe, 1, style::AXIS_COLORS[index]);
                response
            })
        })
        .inner
    })
    .inner
}
