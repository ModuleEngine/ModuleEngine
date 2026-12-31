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

// A search result keeps its owner on a second line. When browsing a single
// group, a compact row leaves the right hand side for the authored state.
fn grouped_row(
    ui: &mut egui::Ui,
    record: &CapabilityRecord,
    icon: super::super::editor_ui::Icon,
    selected: bool,
    alternate: bool,
) -> egui::Response {
    use super::super::{editor_ui as kit, ui_kit};
    use egui::{TextStyle, Vec2, vec2};
    let title = &record.metadata.label;
    let (rect, response) = ui.allocate_exact_size(
        vec2(ui.available_width(), kit::LIST_ROW_HEIGHT),
        egui::Sense::click(),
    );
    response.widget_info(|| {
        egui::WidgetInfo::selected(
            egui::WidgetType::SelectableLabel,
            ui.is_enabled(),
            selected,
            format!(
                "{} · {} · {}",
                title,
                kind_label(record.metadata.kind),
                participation_label(record)
            ),
        )
    });
    if alternate && !selected && !response.hovered() {
        ui.painter()
            .rect_filled(rect, kit::CONTROL_RADIUS, kit::RAISED);
    }
    ui_kit::list_row(ui, &response, selected);
    let painter = ui.painter().with_clip_rect(rect);
    let center = rect.center().y;
    kit::paint_icon(
        &painter,
        egui::Rect::from_center_size(
            egui::pos2(rect.left() + 15., center),
            Vec2::splat(kit::ICON_SIZE),
        ),
        icon,
        icon.type_color().unwrap_or(kit::SECONDARY),
    );
    // This describes authored participation only, never hardware readiness.
    let (status, bg, fg) = match record.participation.value {
        Some(true) => ("In use", kit::BADGE_OK_BG, kit::BADGE_OK_TEXT),
        Some(false) => ("Not selected", kit::SELECTION, kit::TEXT),
        None => ("Unknown", kit::BADGE_WARN_BG, kit::BADGE_WARN_TEXT),
    };
    let badge = painter.layout_no_wrap(status.into(), TextStyle::Small.resolve(ui.style()), fg);
    let size = vec2(
        badge.size().x + 2. * f32::from(kit::BADGE_PADDING_X),
        badge.size().y.max(kit::BADGE_HEIGHT),
    );
    let badge_rect =
        egui::Rect::from_center_size(egui::pos2(rect.right() - size.x * 0.5 - 4., center), size);
    painter.rect_filled(badge_rect, kit::BADGE_RADIUS, bg);
    painter.galley(badge_rect.center() - badge.size() * 0.5, badge, fg);
    let left = rect.left() + 28.;
    let right = badge_rect.left() - kit::BLOCK_GAP;
    let label = egui::WidgetText::from(title.as_str()).into_galley(
        ui,
        Some(egui::TextWrapMode::Truncate),
        (right - left).max(1.),
        TextStyle::Body,
    );
    let kind = painter.layout_no_wrap(
        kind_label(record.metadata.kind).into(),
        TextStyle::Monospace.resolve(ui.style()),
        kit::SECONDARY,
    );
    if left + label.size().x + kit::BLOCK_GAP + kind.size().x <= right {
        painter.galley(
            egui::pos2(right - kind.size().x, center - kind.size().y * 0.5),
            kind,
            kit::SECONDARY,
        );
    }
    painter.galley(
        egui::pos2(left, center - label.size().y * 0.5),
        label,
        kit::TEXT,
    );
    response
}

pub(super) enum RowStyle {
    Group { alternate: bool },
    Search,
    Stacked,
}

impl OverviewPane {
    pub(super) fn record_row(
        &mut self,
        ui: &mut egui::Ui,
        record: &CapabilityRecord,
        style: RowStyle,
    ) {
        let key = CapabilityKey::from(record);
        let selected = self.selected.as_ref() == Some(&key);
        ui.push_id((&record.id, kind_label(record.metadata.kind)), |ui| {
            let icon = if matches!(
                record.metadata.kind,
                CapabilityKind::RenderPass | CapabilityKind::ComponentData
            ) {
                super::super::editor_ui::Icon::Component
            } else {
                super::super::editor_ui::Icon::Module
            };
            let category = if matches!(style, RowStyle::Search) {
                owner_label(record.metadata.owner)
            } else {
                kind_label(record.metadata.kind)
            };
            let response = if let RowStyle::Group { alternate } = style {
                grouped_row(ui, record, icon, selected, alternate)
            } else {
                super::super::editor_ui::two_line_row(
                    ui,
                    &record.metadata.label,
                    &format!("{} · {}", category, participation_label(record)),
                    selected,
                    icon,
                )
            };
            if response
                .on_hover_ui(|ui| {
                    ui.strong(&record.metadata.label);
                    ui.label(format!("{} · {}", category, participation_label(record)));
                    ui.label(&record.metadata.purpose);
                })
                .clicked()
            {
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

/// Independent wide-view surfaces. Content retains its existing 6 pt inset;
/// only the 5 pt frame between their outer bounds is exposed.
pub(super) fn split_island_rects(body: egui::Rect, top: f32) -> [egui::Rect; 2] {
    use super::super::editor_ui as kit;
    let inset = kit::PANE_BODY_INSET;
    let left = egui::Rect::from_min_max(
        egui::pos2(body.left() - inset, top - inset),
        egui::pos2(
            body.left() + kit::CAPABILITIES_WIDTH + inset,
            body.bottom() + inset,
        ),
    );
    let right = egui::Rect::from_min_max(
        egui::pos2(left.right() + kit::ISLAND_GAP, left.top()),
        egui::pos2(body.right() + inset, left.bottom()),
    );
    [left, right]
}
