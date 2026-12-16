use crate::assets_ui::{AssetKind, AssetTile, BrowserAction};
use crate::material_preview::MaterialPreview;
use eframe::egui;
use module_engine_core::{GraphDocument, MaterialAsset, same_component_json};
use module_engine_project::{AssetManifest, hash_bytes, resolve_relative};
use serde_json::{Value, json};
use std::{
    fs::File,
    io::Read,
    path::{Path, PathBuf},
};

#[cfg(feature = "verification")]
fn roughness_capture_id() -> egui::Id {
    egui::Id::new("material-capture-roughness")
}

#[cfg(feature = "verification")]
#[derive(Clone, Copy)]
pub(crate) struct MaterialDetailsCapture {
    pub roughness: egui::Rect,
    pub apply: Option<egui::Rect>,
    pub value: f64,
    pub preview_ready: bool,
}

pub(crate) struct MaterialDetails {
    root: PathBuf,
    backend: PathBuf,
    active: Option<String>,
    drafts: std::collections::BTreeMap<String, MaterialDraft>,
    preview: Option<MaterialPreview>,
    load_error: Option<String>,
    #[cfg(feature = "verification")]
    pub capture: Option<MaterialDetailsCapture>,
}

impl MaterialDetails {
    pub(crate) fn new(root: &Path, backend: &Path) -> Self {
        Self {
            root: root.into(),
            backend: backend.into(),
            active: None,
            drafts: Default::default(),
            preview: None,
            load_error: None,
            #[cfg(feature = "verification")]
            capture: None,
        }
    }

    pub(crate) fn matches(&self, root: &Path, backend: &Path) -> bool {
        self.root == root && self.backend == backend
    }

    #[cfg(feature = "verification")]
    pub(crate) fn diagnostic_drafts(&self) -> Vec<Value> {
        self.drafts
            .iter()
            .filter(|(_, d)| d.dirty())
            .map(|(id, d)| json!({"id":id,"path":d.path,"value":d.value}))
            .collect()
    }

    pub(crate) fn has_drafts(&self) -> bool {
        self.drafts.values().any(MaterialDraft::dirty)
    }

    pub(crate) fn pending_drafts(&self) -> Vec<(String, String)> {
        self.drafts
            .iter()
            .filter(|(_, draft)| draft.dirty())
            .map(|(id, draft)| (id.clone(), draft.path.clone()))
            .collect()
    }

    pub(crate) fn discard_draft(&mut self, id: &str) -> Option<String> {
        let pending = self.drafts.remove(id).and_then(|draft| draft.pending);
        if self.active.as_deref() == Some(id) {
            self.preview = None;
            self.load_error = None;
        }
        pending
    }

    pub(crate) fn finish_apply(
        &mut self,
        document: &GraphDocument,
        id: &str,
        expected: &str,
        accepted: bool,
    ) {
        if let Some(draft) = self.drafts.get_mut(id) {
            draft.finish_apply(
                document.asset_manifest["assets"][id]["sha256"].as_str(),
                expected,
                accepted,
            );
        }
    }

    #[cfg(test)]
    pub(crate) fn test_edit(&mut self, document: &GraphDocument, id: &str, roughness: f64) {
        let draft = self
            .drafts
            .entry(id.into())
            .or_insert_with(|| MaterialDraft::open(&self.root, document, id).unwrap());
        draft.value["roughness"] = json!(roughness);
        self.active = Some(id.into());
    }

    #[cfg(test)]
    pub(crate) fn test_roughness(&self, id: &str) -> Option<f64> {
        self.drafts.get(id)?.value["roughness"].as_f64()
    }
    #[cfg(test)]
    pub(crate) fn test_pending(&self, id: &str) -> bool {
        self.drafts
            .get(id)
            .is_some_and(|draft| draft.pending.is_some())
    }

    #[cfg(any(test, feature = "verification"))]
    pub(crate) fn test_apply(&mut self, id: &str) -> BrowserAction {
        self.drafts.get_mut(id).unwrap().apply(id)
    }

    pub(crate) fn hide(&mut self) {
        if let Some(id) = self.active.take()
            && self.drafts.get(&id).is_some_and(|draft| !draft.dirty())
        {
            self.drafts.remove(&id);
        }
        self.preview = None;
        self.load_error = None;
        #[cfg(feature = "verification")]
        {
            self.capture = None;
        }
    }

    pub(crate) fn ui(
        &mut self,
        ui: &mut egui::Ui,
        asset: &AssetTile,
        document: &GraphDocument,
        tiles: &[AssetTile],
        busy: bool,
    ) -> Option<BrowserAction> {
        if self.active.as_deref() != Some(asset.id.as_str()) {
            self.hide();
            self.active = Some(asset.id.clone());
        }
        #[cfg(feature = "verification")]
        {
            self.capture = None;
            ui.ctx()
                .data_mut(|data| data.remove::<egui::Rect>(roughness_capture_id()));
        }

        let hash = document.asset_manifest["assets"][&asset.id]["sha256"].as_str();
        if let Some(draft) = self.drafts.get(&asset.id)
            && !busy
            && !draft.dirty()
            && hash != Some(draft.hash.as_str())
        {
            self.drafts.remove(&asset.id);
            self.preview = None;
        }
        if !self.drafts.contains_key(&asset.id) && self.load_error.is_none() {
            match MaterialDraft::open(&self.root, document, &asset.id) {
                Ok(draft) => {
                    self.drafts.insert(asset.id.clone(), draft);
                }
                Err(error) => self.load_error = Some(error),
            }
        }
        if let Some(error) = &self.load_error {
            #[cfg(feature = "verification")]
            trace_capture(ui.ctx(), format!("load error: {error}"));
            ui.colored_label(ui.visuals().error_fg_color, error);
            if ui.button("Retry material").clicked() {
                self.load_error = None;
            }
            return None;
        }

        let draft = self
            .drafts
            .get_mut(&asset.id)
            .expect("loaded selected material");
        let stale = hash != Some(draft.hash.as_str());
        let writable = ui.is_enabled() && !busy && !asset.protected && !stale;
        if stale {
            #[cfg(feature = "verification")]
            trace_capture(ui.ctx(), "material hash changed".into());
            ui.colored_label(ui.visuals().error_fg_color, "Material changed on disk.");
            if ui
                .add_enabled(!busy, egui::Button::new("Discard draft and reload"))
                .clicked()
            {
                self.drafts.remove(&asset.id);
                self.preview = None;
            }
            return None;
        }

        let preview = self
            .preview
            .get_or_insert_with(|| MaterialPreview::new(self.backend.clone()));
        let width = ui.available_width();
        let (_sphere, (_apply, action)) = ui
            .push_id(&asset.id, |ui| {
                let top = if width >= 205. {
                    let edge = (width * 0.31).clamp(56., 92.);
                    let control_width = width - edge - ui.spacing().item_spacing.x;
                    ui.horizontal_top(|ui| {
                        let sphere = preview.show(ui, edge);
                        let controls = ui
                            .allocate_ui_with_layout(
                                egui::vec2(control_width, 0.),
                                egui::Layout::top_down(egui::Align::Min),
                                |ui| {
                                    ui.set_width(control_width);
                                    draft.controls(ui, &asset.id, writable, busy)
                                },
                            )
                            .inner;
                        (sphere, controls)
                    })
                    .inner
                } else {
                    let controls = draft.controls(ui, &asset.id, writable, busy);
                    (preview.show(ui, width.clamp(1., 72.)), controls)
                };
                preview.show_status(ui);
                ui.add_enabled_ui(writable, |ui| edit_fields(ui, &mut draft.value, tiles));
                top
            })
            .inner;
        preview.update(ui.ctx(), &self.root, &draft.value, &document.asset_manifest);

        #[cfg(feature = "verification")]
        {
            let clip = ui.clip_rect().intersect(ui.ctx().content_rect());
            let roughness = ui
                .ctx()
                .data_mut(|data| data.get_temp::<egui::Rect>(roughness_capture_id()));
            let sphere_visible = clip.contains_rect(_sphere);
            if std::env::var_os("MODULE_ENGINE_CAPTURE_MATERIAL").is_some() {
                trace_capture(
                    ui.ctx(),
                    format!(
                        "selected {}; roughness {:?}; sphere {:?}; clip {:?}; preview {:?}",
                        asset.path,
                        roughness,
                        _sphere,
                        clip,
                        preview.capture_status()
                    ),
                );
            }
            self.capture = roughness
                .filter(|rect| rect.is_positive() && clip.contains_rect(*rect))
                .zip(draft.value["roughness"].as_f64())
                .map(|(roughness, value)| MaterialDetailsCapture {
                    roughness,
                    apply: (_apply.enabled() && clip.contains_rect(_apply.rect))
                        .then_some(_apply.rect),
                    value,
                    preview_ready: preview.has_current_texture() && sphere_visible,
                });
        }
        action
    }
}

#[cfg(feature = "verification")]
fn trace_capture(ctx: &egui::Context, status: String) {
    if std::env::var_os("MODULE_ENGINE_CAPTURE_MATERIAL").is_none() {
        return;
    }
    ctx.data_mut(|data| {
        let id = egui::Id::new("material-details-capture-status");
        if data.get_temp::<String>(id).as_ref() != Some(&status) {
            eprintln!("Material Details diagnostic: {status}");
            data.insert_temp(id, status);
        }
    });
}

struct MaterialDraft {
    path: String,
    hash: String,
    original: Value,
    value: Value,
    pending: Option<String>,
}

impl MaterialDraft {
    fn open(root: &Path, document: &GraphDocument, id: &str) -> Result<Self, String> {
        let manifest = AssetManifest::from_value(&document.asset_manifest)?;
        let entry = manifest.assets.get(id).ok_or("Unknown material asset")?;
        if module_engine_project::AssetKind::for_path(&entry.path)
            != module_engine_project::AssetKind::Material
        {
            return Err("Choose a .material asset".into());
        }
        let mut bytes = Vec::new();
        let source = resolve_relative(root, &entry.path)?;
        File::open(source)
            .and_then(|file| file.take(65_537).read_to_end(&mut bytes))
            .map_err(|e| e.to_string())?;
        if hash_bytes(&bytes) != entry.sha256 {
            return Err("Material changed on disk. Refresh Assets before editing.".into());
        }
        MaterialAsset::parse(&bytes)?;
        let value: Value = serde_json::from_slice(&bytes).map_err(|e| e.to_string())?;
        Ok(Self {
            path: entry.path.clone(),
            hash: entry.sha256.clone(),
            original: value.clone(),
            value,
            pending: None,
        })
    }

    fn dirty(&self) -> bool {
        !same_component_json(Some(&self.original), Some(&self.value))
    }

    fn controls(
        &mut self,
        ui: &mut egui::Ui,
        id: &str,
        writable: bool,
        busy: bool,
    ) -> (egui::Response, Option<BrowserAction>) {
        ui.add_enabled_ui(writable, |ui| {
            edit_factor(ui, &mut self.value, "roughness", "Roughness", 1., 0. ..=1.);
        });
        ui.horizontal_wrapped(|ui| {
            let dirty = self.dirty();
            let apply = ui.add_enabled(writable && dirty, egui::Button::new("Apply"));
            let action = apply.clicked().then(|| self.apply(id));
            if dirty
                && ui
                    .add_enabled(!busy, egui::Button::new("Discard draft"))
                    .clicked()
            {
                self.value = self.original.clone();
                self.pending = None;
            }
            (apply, action)
        })
        .inner
    }

    fn bytes(&self) -> Vec<u8> {
        let mut bytes = serde_json::to_vec_pretty(&self.value).expect("JSON value");
        bytes.push(b'\n');
        bytes
    }

    fn apply(&mut self, id: &str) -> BrowserAction {
        let bytes = self.bytes();
        self.pending = Some(hash_bytes(&bytes));
        BrowserAction::SaveMaterial {
            id: id.into(),
            expected_hash: self.hash.clone(),
            bytes,
        }
    }

    fn finish_apply(&mut self, current: Option<&str>, expected: &str, accepted: bool) {
        if self.pending.as_deref() != Some(expected) {
            return;
        }
        self.pending = None;
        // Another pane can publish the same asset. Only acknowledge this draft
        // when its current bytes are exactly the accepted request's bytes.
        if accepted && current == Some(expected) && hash_bytes(&self.bytes()) == expected {
            self.hash = expected.into();
            self.original = self.value.clone();
        }
    }
}

fn edit_fields(ui: &mut egui::Ui, value: &mut Value, tiles: &[AssetTile]) {
    ui.weak("Inherited fields use the model’s material.");
    for (field, label, default) in [
        ("base_color", "Base color", &([1.; 4][..])),
        ("emissive", "Emissive", &([0.; 3][..])),
    ] {
        ui.push_id(field, |ui| {
            if override_field(ui, value, field, label, json!(default)) {
                ui.horizontal_wrapped(|ui| {
                    let channels = value[field].as_array_mut().expect("validated color");
                    for (name, channel) in ["R", "G", "B", "A"].into_iter().zip(channels) {
                        let mut linear = channel.as_f64().expect("validated color channel");
                        if ui
                            .add(
                                egui::DragValue::new(&mut linear)
                                    .range(0. ..=1.)
                                    .speed(0.01)
                                    .prefix(format!("{name} ")),
                            )
                            .changed()
                        {
                            *channel = json!(linear);
                        }
                    }
                });
            }
        });
    }
    for (field, label, default, range) in [
        ("metallic", "Metallic", 1., 0. ..=1.),
        (
            "normal_scale",
            "Normal scale",
            1.,
            f32::MIN as f64..=f32::MAX as f64,
        ),
        ("occlusion_strength", "Occlusion strength", 1., 0. ..=1.),
        ("alpha_cutoff", "Alpha cutoff", 0.5, 0. ..=f32::MAX as f64),
    ] {
        edit_factor(ui, value, field, label, default, range);
    }
    choice(
        ui,
        value,
        "alpha_mode",
        "Alpha mode",
        &[
            ("Opaque", json!("opaque")),
            ("Mask", json!("mask")),
            ("Blend", json!("blend")),
        ],
    );
    choice(
        ui,
        value,
        "double_sided",
        "Sidedness",
        &[
            ("Single-sided", json!(false)),
            ("Double-sided", json!(true)),
        ],
    );
    for (field, label) in [
        ("base_color_texture", "Base color map"),
        ("metallic_roughness_texture", "Metallic / roughness map"),
        ("normal_texture", "Normal map"),
        ("occlusion_texture", "Occlusion map"),
        ("emissive_texture", "Emissive map"),
    ] {
        ui.label(label);
        let selected = value[field].as_str().unwrap_or("Inherited").to_owned();
        egui::ComboBox::from_id_salt(field)
            .selected_text(&selected)
            .width(ui.available_width())
            .truncate()
            .show_ui(ui, |ui| {
                let inherit = value[field].is_null();
                if ui.selectable_label(inherit, "Inherited").clicked() && !inherit {
                    value.as_object_mut().unwrap().remove(field);
                }
                for tile in tiles.iter().filter(|tile| tile.kind == AssetKind::Texture) {
                    if ui
                        .selectable_label(selected == tile.path, &tile.path)
                        .clicked()
                    {
                        value[field] = json!(tile.path);
                    }
                }
            })
            .response
            .on_hover_text(selected);
    }
}

fn edit_factor(
    ui: &mut egui::Ui,
    value: &mut Value,
    field: &str,
    label: &str,
    default: f64,
    range: std::ops::RangeInclusive<f64>,
) {
    ui.push_id(field, |ui| {
        ui.horizontal_wrapped(|ui| {
            if override_field(ui, value, field, label, json!(default)) {
                let mut factor = value[field].as_f64().expect("validated factor");
                let response = ui.add(egui::DragValue::new(&mut factor).range(range).speed(0.01));
                #[cfg(feature = "verification")]
                if field == "roughness" && response.enabled() {
                    ui.ctx().data_mut(|data| {
                        data.insert_temp(roughness_capture_id(), response.interact_rect);
                    });
                }
                if response.changed() {
                    value[field] = json!(factor);
                }
            }
        });
    });
}

fn override_field(
    ui: &mut egui::Ui,
    value: &mut Value,
    field: &str,
    label: &str,
    default: Value,
) -> bool {
    let mut enabled = !value[field].is_null();
    if ui
        .checkbox(&mut enabled, label)
        .on_hover_text("Override the model's material value")
        .changed()
    {
        if enabled {
            value[field] = default;
        } else {
            value.as_object_mut().unwrap().remove(field);
        }
    }
    enabled
}

fn choice(
    ui: &mut egui::Ui,
    value: &mut Value,
    field: &str,
    label: &str,
    choices: &[(&str, Value)],
) {
    ui.horizontal_wrapped(|ui| {
        ui.label(label);
        let selected = choices
            .iter()
            .find(|(_, option)| option == &value[field])
            .map_or("Inherited", |(label, _)| *label);
        egui::ComboBox::from_id_salt(field)
            .selected_text(selected)
            .show_ui(ui, |ui| {
                let inherit = value[field].is_null();
                if ui.selectable_label(inherit, "Inherited").clicked() && !inherit {
                    value.as_object_mut().unwrap().remove(field);
                }
                for (label, option) in choices {
                    if ui
                        .selectable_label(option == &value[field], *label)
                        .clicked()
                    {
                        value[field] = option.clone();
                    }
                }
            });
    });
}
