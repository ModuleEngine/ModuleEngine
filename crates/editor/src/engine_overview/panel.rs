//! Engine overview view state and read-only record presentation.
//! Navigation/application remains in the existing Editor controller.
use super::{fact_label, kind_label, owner_label, participation_label};
use eframe::egui;
use module_engine_core::{CapabilityKind, CapabilityOwner, CapabilityRecord};

#[derive(Clone, Copy, Default, PartialEq)]
pub(super) enum Section {
    #[default]
    Capabilities,
    Alternatives,
    Pins,
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(super) struct CapabilityKey {
    pub(super) id: String,
    pub(super) kind: CapabilityKind,
}
impl From<&CapabilityRecord> for CapabilityKey {
    fn from(record: &CapabilityRecord) -> Self {
        Self {
            id: record.id.clone(),
            kind: record.metadata.kind,
        }
    }
}
#[derive(Clone, serde::Serialize, serde::Deserialize)]
#[serde(default, deny_unknown_fields)]
pub(in crate::app) struct OverviewPane {
    pub(super) selected: Option<CapabilityKey>,
    pub(super) search: String,
    pub(super) owner: CapabilityOwner,
    pub(super) detail_open: bool,
    #[serde(skip)]
    pub(super) section: Section,
}
impl PartialEq for OverviewPane {
    fn eq(&self, other: &Self) -> bool {
        // The active section belongs to the current UI session.
        self.selected == other.selected
            && self.search == other.search
            && self.owner == other.owner
            && self.detail_open == other.detail_open
    }
}

impl Default for OverviewPane {
    fn default() -> Self {
        Self {
            selected: None,
            search: String::new(),
            owner: CapabilityOwner::Engine,
            detail_open: false,
            section: Section::default(),
        }
    }
}

impl OverviewPane {
    pub(super) fn record_row(
        &mut self,
        ui: &mut egui::Ui,
        record: &CapabilityRecord,
        searching: bool,
    ) {
        let key = CapabilityKey::from(record);
        let selected = self.selected.as_ref() == Some(&key);
        ui.push_id((&record.id, kind_label(record.metadata.kind)), |ui| {
            let response = super::super::editor_ui::two_line_row(
                ui,
                &record.metadata.label,
                &format!(
                    "{} · {}",
                    if searching {
                        owner_label(record.metadata.owner)
                    } else {
                        kind_label(record.metadata.kind)
                    },
                    participation_label(record)
                ),
                selected,
                if matches!(
                    record.metadata.kind,
                    CapabilityKind::RenderPass | CapabilityKind::ComponentData
                ) {
                    super::super::editor_ui::Icon::Component
                } else {
                    super::super::editor_ui::Icon::Module
                },
            );
            if response.on_hover_text(&record.metadata.purpose).clicked() {
                self.selected = Some(key);
                self.owner = record.metadata.owner;
                self.detail_open = true;
            }
        });
    }
}

pub(super) fn summary(ui: &mut egui::Ui, record: &CapabilityRecord, offered: &str) {
    super::super::ui_kit::section_strip(ui, "Summary");
    for (label, value) in [
        (
            "Installed",
            if record.installed {
                "Yes".into()
            } else {
                "No".into()
            },
        ),
        (offered, fact_label(&record.available).to_owned()),
        (
            "Authored participation",
            fact_label(&record.participation).to_owned(),
        ),
    ] {
        super::super::ui_kit::labelled_row(
            ui,
            label,
            (ui.available_width() * 0.48).clamp(super::super::editor_ui::FORM_LABEL_WIDTH, 166.),
            |ui| {
                ui.add(egui::Label::new(value).wrap());
            },
        );
    }
}
