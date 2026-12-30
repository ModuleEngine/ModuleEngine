//! Shared editor drawing primitives. No project, command, persistence or runtime state.
use eframe::egui::{self, Color32, Response, Stroke, Vec2};

pub mod icons;
pub mod tokens;

use tokens::*;

/// Full-width visual strip; the caller keeps section state and commands.
pub fn section_strip(ui: &mut egui::Ui, title: &str) -> Response {
    let (rect, response) = ui.allocate_exact_size(
        Vec2::new(ui.available_width(), SECTION_STRIP_HEIGHT),
        egui::Sense::hover(),
    );
    ui.painter().rect_filled(rect, 0, RAISED);
    let galley = egui::WidgetText::from(egui::RichText::new(title).strong().color(TEXT))
        .into_galley(
            ui,
            Some(egui::TextWrapMode::Truncate),
            (rect.width() - 2. * SECTION_STRIP_PADDING_X).max(0.),
            egui::TextStyle::Body,
        );
    ui.painter().with_clip_rect(rect).galley(
        rect.left_center() + Vec2::new(SECTION_STRIP_PADDING_X, -galley.size().y * 0.5),
        galley,
        TEXT,
    );
    response.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Label, true, title));
    response
}

/// Flat section preserving the caller's existing collapsing-state ID.
pub fn collapsible_section<R>(
    ui: &mut egui::Ui,
    title: &str,
    default_open: bool,
    body: impl FnOnce(&mut egui::Ui) -> R,
) -> Option<R> {
    let id = ui.make_persistent_id(egui::IdSalt::new(title));
    let mut state = egui::collapsing_header::CollapsingState::load_with_default_open(
        ui.ctx(),
        id,
        default_open,
    );
    let (rect, response) = ui.allocate_exact_size(
        Vec2::new(ui.available_width(), SECTION_STRIP_HEIGHT),
        egui::Sense::click(),
    );
    ui.painter().rect_filled(rect, 0, RAISED);
    icons::paint_icon(
        ui.painter(),
        egui::Rect::from_center_size(rect.left_center() + Vec2::new(14., 0.), Vec2::splat(12.)),
        if state.is_open() {
            icons::Icon::ChevronDown
        } else {
            icons::Icon::ChevronRight
        },
        SECONDARY,
    );
    let galley = egui::WidgetText::from(egui::RichText::new(title).strong()).into_galley(
        ui,
        Some(egui::TextWrapMode::Truncate),
        (rect.width() - 32.).max(0.),
        egui::TextStyle::Body,
    );
    ui.painter().with_clip_rect(rect).galley(
        rect.left_center() + Vec2::new(28., -galley.size().y * 0.5),
        galley,
        TEXT,
    );
    response.widget_info(|| {
        egui::WidgetInfo::selected(
            egui::WidgetType::CollapsingHeader,
            ui.is_enabled(),
            state.is_open(),
            title,
        )
    });
    if response.clicked() {
        state.toggle(ui);
    }
    paint_keyboard_focus(ui, &response, false);
    state
        .show_body_unindented(ui, |ui| {
            egui::Frame::new()
                .inner_margin(egui::Margin::symmetric(
                    SECTION_BODY_PADDING_X,
                    SECTION_BODY_PADDING_Y,
                ))
                .show(ui, body)
                .inner
        })
        .map(|response| response.inner)
}

pub fn column_separator(ui: &mut egui::Ui, height: f32) {
    let (rect, _) =
        ui.allocate_exact_size(Vec2::new(SEPARATOR_WIDTH, height), egui::Sense::hover());
    ui.painter().rect_filled(rect, 0, CONTROL_BORDER);
}

/// Preserve the existing form's label width and single horizontal control route.
pub fn labelled_row<R>(
    ui: &mut egui::Ui,
    label: &str,
    label_width: f32,
    controls: impl FnOnce(&mut egui::Ui) -> R,
) -> R {
    ui.horizontal(|ui| {
        ui.add_sized(
            Vec2::new(label_width, COMPACT_CONTROL_SIZE),
            egui::Label::new(egui::RichText::new(label).color(SECONDARY)).wrap(),
        );
        controls(ui)
    })
    .inner
}

/// Label-control association for forms; preserves the widget's native metadata/value.
pub fn labelled_control(
    ui: &mut egui::Ui,
    label: &str,
    label_width: f32,
    control: impl FnOnce(&mut egui::Ui) -> Response,
) -> Response {
    ui.horizontal(|ui| {
        let label = ui.add_sized(
            Vec2::new(label_width, COMPACT_CONTROL_SIZE),
            egui::Label::new(egui::RichText::new(label).color(SECONDARY)).wrap(),
        );
        control(ui).labelled_by(label.id)
    })
    .inner
}

/// Shared row appearance over the caller's original rect, stable ID and hit area.
pub fn list_row(ui: &egui::Ui, response: &Response, selected: bool) {
    if selected || response.hovered() {
        ui.painter().rect_filled(
            response.rect,
            CONTROL_RADIUS,
            if selected { SELECTION } else { RAISED },
        );
    }
    if selected {
        ui.painter().line_segment(
            [response.rect.left_top(), response.rect.left_bottom()],
            Stroke::new(SELECTION_MARKER_WIDTH, FOCUS),
        );
    }
    paint_keyboard_focus(ui, response, false);
}

/// Neutral, non-interactive metadata badge. Body size remains the configured size.
pub fn badge(ui: &mut egui::Ui, text: &str) -> Response {
    badge_with_tone(ui, text, BadgeTone::Neutral)
}

#[derive(Clone, Copy)]
pub enum BadgeTone {
    Neutral,
    Warning,
}

pub fn badge_with_tone(ui: &mut egui::Ui, text: &str, tone: BadgeTone) -> Response {
    let (background, foreground) = match tone {
        BadgeTone::Neutral => (SELECTION, TEXT),
        BadgeTone::Warning => (BADGE_WARN_BG, BADGE_WARN_TEXT),
    };
    egui::Frame::new()
        .fill(background)
        .corner_radius(BADGE_RADIUS)
        .inner_margin(egui::Margin::symmetric(BADGE_PADDING_X, 0))
        .show(ui, |ui| {
            ui.set_min_height(BADGE_HEIGHT);
            ui.label(egui::RichText::new(text).color(foreground))
        })
        .response
}

pub fn shell_menu_style(style: &mut egui::Style) {
    style.spacing.button_padding = Vec2::new(MENU_PADDING_X, 0.);
    style.spacing.interact_size.y = BUTTON_HEIGHT;
    style.spacing.item_spacing.x = TOP_ROW_GAP;
    style.visuals.widgets.inactive.bg_stroke = Stroke::NONE;
    style.visuals.widgets.hovered.bg_stroke = Stroke::NONE;
}

pub fn shell_menu_group_width(ui: &egui::Ui) -> f32 {
    let font = egui::TextStyle::Button.resolve(ui.style());
    if ui.available_width() < COMPACT_HOST_WIDTH {
        let menu = ui
            .painter()
            .layout_no_wrap("Menu".into(), font, TEXT)
            .size()
            .x
            + 2. * MENU_PADDING_X;
        return (menu + WORKSPACE_GROUP_MAX_WIDTH + 2. * TOP_ROW_GAP).min(ui.available_width());
    }
    let labels: f32 = ["File", "Edit", "Tools", "Windows"]
        .iter()
        .map(|label| {
            ui.painter()
                .layout_no_wrap((*label).into(), font.clone(), TEXT)
                .size()
                .x
        })
        .sum();
    let menus = labels + 8. * MENU_PADDING_X + 3. * TOP_ROW_GAP;
    let workspace = (ui.available_width() - menus - 2. * TOP_ROW_GAP)
        .clamp(WORKSPACE_GROUP_MIN_WIDTH, WORKSPACE_GROUP_MAX_WIDTH);
    (menus + workspace + 2. * TOP_ROW_GAP).min(ui.available_width())
}

pub fn project_group_min_width(ui: &egui::Ui, dirty: bool) -> f32 {
    let badge = if dirty {
        ui.painter()
            .layout_no_wrap(
                "Unsaved".into(),
                egui::TextStyle::Body.resolve(ui.style()),
                TEXT,
            )
            .size()
            .x
            + 2. * f32::from(BADGE_PADDING_X)
            + TOP_ROW_GAP
    } else {
        0.
    };
    PROJECT_TITLE_MIN_WIDTH + 4. * BUTTON_HEIGHT + 8. * TOP_ROW_GAP + badge
}

pub fn project_title_width(ui: &egui::Ui, dirty: bool) -> f32 {
    (ui.available_width() - project_group_min_width(ui, dirty) + PROJECT_TITLE_MIN_WIDTH)
        .clamp(PROJECT_TITLE_MIN_WIDTH, PROJECT_TITLE_MAX_WIDTH)
}

pub fn chrome_separator(ui: &mut egui::Ui) {
    let (rect, _) = ui.allocate_exact_size(
        Vec2::new(SEPARATOR_WIDTH, SEPARATOR_HEIGHT),
        egui::Sense::hover(),
    );
    ui.painter().rect_filled(rect, 0, CONTROL_BORDER);
}

/// A locked toolbar yields its rows to the explanation. At narrow widths
/// the message can take more lines than the controls, so reserve both
/// before laying out the file list. Never add a separate empty notice row.
pub fn asset_toolbar(
    ui: &mut egui::Ui,
    busy: bool,
    reason: Option<&str>,
    commands: impl FnOnce(&mut egui::Ui),
) -> Response {
    let width = ui.available_width();
    let message = reason.filter(|_| busy).map(|text| {
        ui.painter().layout(
            text.to_owned(),
            egui::TextStyle::Body.resolve(ui.style()),
            TEXT,
            (width - 2.).max(1.),
        )
    });
    let area = ui
        .horizontal_wrapped(|ui| {
            ui.set_min_width(ui.available_width());
            if busy {
                ui.disable();
            }
            if let Some(text) = &message {
                ui.set_invisible();
                ui.set_min_height(text.size().y + 2.);
            }
            commands(ui);
        })
        .response;
    if let Some(text) = message {
        // The disabled controls may be wider than the pane. Reuse the
        // exact measured lines inside the original panel width.
        let rect = area.rect.with_max_x(area.rect.left() + width);
        let mut notice = ui.new_child(
            egui::UiBuilder::new()
                .max_rect(rect)
                .layout(egui::Layout::left_to_right(egui::Align::Center)),
        );
        notice.shrink_clip_rect(rect);
        notice.add(egui::Label::new(text));
    }
    area
}

/// One collapsed status row. Explicit operation expansion may grow the details area.
pub fn status_row(
    ui: &mut egui::Ui,
    status: &str,
    runtime: Option<&str>,
    has_activity: bool,
    activity: impl FnOnce(&mut egui::Ui),
) {
    let groups = 1 + usize::from(runtime.is_some()) + usize::from(has_activity);
    let gaps = (groups - 1) as f32 * (2. * TOP_ROW_GAP + SEPARATOR_WIDTH);
    let width = (ui.available_width() - gaps).max(0.);
    let runtime_width = runtime.map_or(0., |text| {
        ui.painter()
            .layout_no_wrap(
                text.into(),
                egui::TextStyle::Body.resolve(ui.style()),
                SECONDARY,
            )
            .size()
            .x
            .min(width * 0.35)
    });
    let activity_width = if has_activity {
        (width - runtime_width) * 0.6
    } else {
        0.
    };
    let status_width = (width - runtime_width - activity_width).max(0.);
    ui.set_min_height(STATUS_BAR_HEIGHT);
    ui.horizontal_top(|ui| {
        ui.spacing_mut().item_spacing.x = TOP_ROW_GAP;
        ui.allocate_ui_with_layout(
            Vec2::new(status_width, STATUS_BAR_HEIGHT),
            egui::Layout::left_to_right(egui::Align::Center),
            |ui| {
                // Navigation remains in the headers; keep the raw status for diagnostics.
                if !status.starts_with("Active window: ") {
                    ui.add(egui::Label::new(egui::RichText::new(status).small()).truncate())
                        .on_hover_text(status);
                }
            },
        );
        if has_activity {
            chrome_separator(ui);
            ui.allocate_ui_with_layout(
                Vec2::new(activity_width, STATUS_BAR_HEIGHT),
                egui::Layout::top_down(egui::Align::Min),
                activity,
            );
        }
        if let Some(runtime) = runtime {
            chrome_separator(ui);
            ui.allocate_ui_with_layout(
                Vec2::new(runtime_width, STATUS_BAR_HEIGHT),
                egui::Layout::left_to_right(egui::Align::Center),
                |ui| {
                    ui.add(
                        egui::Label::new(egui::RichText::new(runtime).color(SECONDARY)).truncate(),
                    )
                    .on_hover_text(runtime);
                },
            );
        }
    });
}

/// Shared outer surface for main and detached island hosts.
pub fn island_host_frame() -> egui::Frame {
    egui::Frame::new().fill(FRAME).inner_margin(FRAME_PADDING)
}

/// Cover only the four exterior corners after pane content, including GPU images.
/// No texture readback, image-coordinate change or render-service ownership.
pub fn island_corner_masks(painter: &egui::Painter, rect: egui::Rect) {
    let radius = f32::from(ISLAND_RADIUS)
        .min(rect.width() * 0.5)
        .min(rect.height() * 0.5);
    if radius <= 0. {
        return;
    }
    for (corner, direction) in [
        (rect.left_top(), Vec2::new(1., 1.)),
        (rect.right_top(), Vec2::new(-1., 1.)),
        (rect.right_bottom(), Vec2::new(-1., -1.)),
        (rect.left_bottom(), Vec2::new(1., -1.)),
    ] {
        // Triangular fan is valid for this concave exterior region; a convex
        // polygon would incorrectly cover pixels inside the quarter circle.
        let mut mesh = egui::Mesh::default();
        mesh.colored_vertex(corner, FRAME);
        for index in 0..=24 {
            let angle = std::f32::consts::FRAC_PI_2 * index as f32 / 24.;
            let local = Vec2::new(radius * (1. - angle.sin()), radius * (1. - angle.cos()));
            mesh.colored_vertex(corner + local * direction, FRAME);
            if index > 0 {
                mesh.add_triangle(0, index, index + 1);
            }
        }
        painter.add(egui::Shape::mesh(mesh));
    }
}

/// Appearance only: callers keep their modal ID, width, actions and close guards.
pub fn dialog_frame() -> egui::Frame {
    egui::Frame::new()
        .fill(FRAME)
        .stroke(Stroke::new(1., SELECTION))
        .corner_radius(DIALOG_RADIUS)
        .inner_margin(DIALOG_BODY_PADDING)
        .shadow(egui::epaint::Shadow {
            offset: DIALOG_SHADOW_OFFSET,
            blur: DIALOG_SHADOW_BLUR,
            spread: 0,
            color: Color32::from_black_alpha(DIALOG_SHADOW_ALPHA),
        })
}

/// Full dialog anatomy; the original padded frame remains for legacy callers.
pub fn dialog_chrome_frame() -> egui::Frame {
    dialog_frame().inner_margin(0)
}

pub fn dialog_heading(ui: &mut egui::Ui, title: &str) {
    let (rect, _) = ui.allocate_exact_size(
        Vec2::new(ui.available_width(), DIALOG_TITLE_HEIGHT),
        egui::Sense::hover(),
    );
    ui.painter().rect_filled(
        rect,
        egui::CornerRadius {
            nw: DIALOG_RADIUS,
            ne: DIALOG_RADIUS,
            sw: 0,
            se: 0,
        },
        RAISED,
    );
    ui.painter()
        .hline(rect.x_range(), rect.bottom(), Stroke::new(1., SELECTION));
    let content = rect.shrink2(Vec2::new(f32::from(DIALOG_BODY_PADDING), 0.));
    let mut heading = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(content)
            .layout(egui::Layout::left_to_right(egui::Align::Center)),
    );
    heading.set_clip_rect(rect.intersect(ui.clip_rect()));
    heading
        .add(egui::Label::new(egui::RichText::new(title).strong()).truncate())
        .on_hover_text(title);
}

pub fn dialog_body<R>(ui: &mut egui::Ui, body: impl FnOnce(&mut egui::Ui) -> R) -> R {
    egui::Frame::new()
        .inner_margin(DIALOG_BODY_PADDING)
        .show(ui, body)
        .inner
}

pub fn dialog_buttons<R>(ui: &mut egui::Ui, body: impl FnOnce(&mut egui::Ui) -> R) -> R {
    egui::Frame::new()
        .inner_margin(egui::Margin {
            left: DIALOG_BODY_PADDING,
            right: DIALOG_BODY_PADDING,
            top: DIALOG_BUTTON_PADDING_TOP,
            bottom: DIALOG_BUTTON_PADDING_BOTTOM,
        })
        .show(ui, |ui| {
            ui.with_layout(
                egui::Layout::right_to_left(egui::Align::Center).with_main_wrap(true),
                body,
            )
            .inner
        })
        .inner
}

pub fn primary_button(ui: &mut egui::Ui, label: &str, enabled: bool) -> Response {
    let response = ui.add_enabled(
        enabled,
        egui::Button::new(egui::RichText::new(label).color(ON_ACCENT)).fill(ACCENT),
    );
    paint_keyboard_focus(ui, &response, true);
    response
}

/// Keep the caller's tab rect and command handling; no selected underline.
pub fn workspace_tab(ui: &mut egui::Ui, label: &str, size: Vec2, selected: bool) -> Response {
    let response = ui.add_sized(
        size,
        egui::Button::new(label)
            .truncate()
            .stroke(Stroke::NONE)
            .selected(selected),
    );
    paint_keyboard_focus(ui, &response, false);
    response
}

/// Explicit focus for frameless controls and primary buttons with a custom fill.
pub fn paint_keyboard_focus(ui: &egui::Ui, response: &Response, on_accent: bool) {
    if response.has_focus() {
        ui.painter().rect_stroke(
            response.rect.shrink(FOCUS_INSET),
            CONTROL_RADIUS,
            Stroke::new(FOCUS_WIDTH, if on_accent { ON_ACCENT } else { FOCUS }),
            egui::StrokeKind::Inside,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shared_element_metrics_match_the_machine_readable_design() {
        let tokens: serde_json::Value = serde_json::from_str(include_str!(
            "../../../../docs/editor-ui-islands-tokens.json"
        ))
        .unwrap();
        for (name, actual) in [
            ("section_strip_height", SECTION_STRIP_HEIGHT),
            ("section_strip_padding_x", SECTION_STRIP_PADDING_X),
            ("badge_height", BADGE_HEIGHT),
            ("badge_padding_x", f32::from(BADGE_PADDING_X)),
            ("dialog_body_padding", f32::from(DIALOG_BODY_PADDING)),
            ("icon", ICON_SIZE),
            ("folder_tile_icon", FOLDER_TILE_ICON_SIZE),
            ("icon_viewbox", ICON_VIEWBOX),
            ("icon_stroke", ICON_STROKE),
            ("frame_padding", f32::from(FRAME_PADDING)),
            ("island_gap", ISLAND_GAP),
            ("pane_body_inset", PANE_BODY_INSET),
            ("pane_header_height", AREA_HEADER_HEIGHT),
            ("pane_header_padding_x", PANE_HEADER_PADDING_X),
            ("button_height_in_header", PANE_HEADER_ACTION_SIZE),
            ("row_height", LIST_ROW_HEIGHT),
            ("row_side_margin", LIST_ROW_SIDE_MARGIN),
            ("form_label_width", FORM_LABEL_WIDTH),
            ("field_height", FIELD_HEIGHT),
            ("section_body_padding_x", f32::from(SECTION_BODY_PADDING_X)),
            ("section_body_padding_y", f32::from(SECTION_BODY_PADDING_Y)),
            ("assets_folders_width", ASSETS_FOLDERS_WIDTH),
            ("assets_details_width", ASSETS_DETAILS_WIDTH),
            ("capabilities_width", CAPABILITIES_WIDTH),
            ("top_row_height", TOP_ROW_HEIGHT),
            ("top_row_padding_x", f32::from(TOP_ROW_PADDING_X)),
            ("top_row_gap", TOP_ROW_GAP),
            ("tab_height", WORKSPACE_TAB_HEIGHT),
            ("status_bar_height", STATUS_BAR_HEIGHT),
            ("status_bar_padding_x", f32::from(STATUS_BAR_PADDING_X)),
            ("separator_height", SEPARATOR_HEIGHT),
        ] {
            assert_eq!(
                actual,
                tokens["metrics"][name].as_f64().unwrap() as f32,
                "{name}"
            );
        }
        assert_eq!(
            u64::from(BADGE_RADIUS),
            tokens["shape"]["badge_radius"].as_u64().unwrap()
        );
    }

    #[test]
    fn shared_elements_draw_real_content_and_preserve_control_results() {
        for body in [12., 14.] {
            let ctx = egui::Context::default();
            crate::app::editor_ui::configure_with_body_size(&ctx, body);
            let mut controls = 0;
            let output = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        Vec2::new(640., 480.),
                    )),
                    ..Default::default()
                },
                |ui| {
                    let section = section_strip(ui, "Shared section");
                    assert_eq!(section.rect.height(), SECTION_STRIP_HEIGHT);
                    let result = labelled_row(ui, "Shared label", 92., |ui| {
                        controls += 1;
                        let _ = ui.button("Existing control");
                        42
                    });
                    assert_eq!(result, 42);
                    let badge = badge(ui, "Existing metadata");
                    assert!(badge.rect.height() >= BADGE_HEIGHT);
                    let (_, row) = ui.allocate_exact_size(
                        Vec2::new(ui.available_width(), 28.),
                        egui::Sense::click(),
                    );
                    list_row(ui, &row, true);
                    let result = dialog_frame().show(ui, |ui| {
                        ui.label("Existing dialog content");
                        7
                    });
                    assert_eq!(result.inner, 7);
                },
            );
            assert_eq!(controls, 1);
            for expected in [
                "Shared section",
                "Shared label",
                "Existing control",
                "Existing metadata",
                "Existing dialog content",
            ] {
                assert!(output.shapes.iter().any(|shape| matches!(&shape.shape, egui::Shape::Text(text) if text.galley.text() == expected)), "{expected}");
            }
            // A shadowed egui Frame paints the shadow and its surface as a group.
            let (shadow, surface) = output
                .shapes
                .iter()
                .find_map(|shape| {
                    let egui::Shape::Vec(layers) = &shape.shape else {
                        return None;
                    };
                    let [egui::Shape::Rect(shadow), egui::Shape::Rect(surface)] = layers.as_slice()
                    else {
                        return None;
                    };
                    (surface.fill == FRAME).then_some((shadow, surface))
                })
                .expect("dialog shadow and surface");
            assert_eq!(
                surface.corner_radius,
                egui::CornerRadius::same(DIALOG_RADIUS)
            );
            assert_eq!(surface.stroke.color, SELECTION);
            assert_eq!(shadow.fill, Color32::from_black_alpha(DIALOG_SHADOW_ALPHA));
            output.drop_without_applying_deltas();
        }
    }

    #[test]
    fn selected_workspace_tab_has_grey_plate_and_separate_focus_without_underline() {
        let ctx = egui::Context::default();
        crate::app::editor_ui::configure(&ctx);
        let mut id = egui::Id::NULL;
        for focused in [false, true] {
            if focused {
                ctx.memory_mut(|memory| memory.request_focus(id));
            }
            let output = ctx.run_ui(egui::RawInput::default(), |ui| {
                let tab = workspace_tab(ui, "Project", Vec2::new(88., COMPACT_CONTROL_SIZE), true);
                id = tab.id;
                assert_eq!(tab.has_focus(), focused);
            });
            assert!(output.shapes.iter().any(
                |shape| matches!(&shape.shape, egui::Shape::Rect(rect) if rect.fill == SELECTION)
            ));
            assert!(
                !output
                    .shapes
                    .iter()
                    .any(|shape| matches!(&shape.shape, egui::Shape::LineSegment { .. }))
            );
            let has_focus_ring = output.shapes.iter().any(|shape| matches!(&shape.shape, egui::Shape::Rect(rect) if rect.stroke.color == FOCUS && rect.stroke.width == FOCUS_WIDTH));
            assert_eq!(has_focus_ring, focused);
            output.drop_without_applying_deltas();
        }
    }

    #[test]
    fn islands_corner_masks_cover_only_bounded_exterior_arcs() {
        let ctx = egui::Context::default();
        let rect = egui::Rect::from_min_size(egui::pos2(20., 30.), Vec2::new(400., 300.));
        let output = ctx.run_ui(egui::RawInput::default(), |ui| {
            island_corner_masks(ui.painter(), rect);
        });
        let meshes: Vec<_> = output
            .shapes
            .iter()
            .filter_map(|shape| {
                if let egui::Shape::Mesh(mesh) = &shape.shape {
                    Some(mesh)
                } else {
                    None
                }
            })
            .collect();
        assert_eq!(meshes.len(), 4);
        for mesh in meshes {
            assert_eq!(mesh.vertices.len(), 26);
            assert_eq!(mesh.indices.len(), 24 * 3);
            assert!(
                mesh.vertices
                    .iter()
                    .all(|v| rect.contains(v.pos) && v.color == FRAME)
            );
            assert!(
                mesh.vertices
                    .iter()
                    .all(|v| !rect.shrink(f32::from(ISLAND_RADIUS) + 0.1).contains(v.pos))
            );
            assert!(mesh.is_valid());
        }
        output.drop_without_applying_deltas();
    }

    #[test]
    fn reserved_notice_keeps_asset_content_origin_stable_in_play_and_edit_modes() {
        for notice in [
            None,
            Some("Stop Play to change assets."),
            Some("Apply or discard Project File edits."),
        ] {
            let ctx = egui::Context::default();
            crate::app::editor_ui::configure(&ctx);
            let output = ctx.run_ui(egui::RawInput::default(), |ui| {
                let start = ui.cursor().top();
                let response = asset_toolbar(ui, notice.is_some(), notice, |ui| {
                    let _ = ui.button("Import…");
                });
                assert_eq!(response.rect.height(), BUTTON_HEIGHT);
                assert_eq!(response.rect.top(), start);
            });
            let text: Vec<_> = output
                .shapes
                .iter()
                .filter_map(|s| match &s.shape {
                    egui::Shape::Text(t) => Some(t.galley.text()),
                    _ => None,
                })
                .collect();
            assert_eq!(text, [notice.unwrap_or("Import…")]);
            output.drop_without_applying_deltas();
        }
    }

    #[test]
    fn shell_status_keeps_channels_separate_in_one_collapsed_row() {
        for width in [320., 1580.] {
            let ctx = egui::Context::default();
            crate::app::editor_ui::configure(&ctx);
            let mut called = 0;
            let output = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        Vec2::new(width, 240.),
                    )),
                    ..Default::default()
                },
                |ui| {
                    let frame = crate::app::editor_ui::status_frame().show(ui, |ui| {
                        status_row(ui, "Saved", Some("t=0.00 · Vulkan"), true, |ui| {
                            called += 1;
                            ui.label("Activity");
                        });
                    });
                    assert_eq!(frame.response.rect.height(), STATUS_BAR_HEIGHT);
                },
            );
            assert_eq!(called, 1);
            let labels: Vec<_> = output
                .shapes
                .iter()
                .filter_map(|shape| match &shape.shape {
                    egui::Shape::Text(text) => Some((
                        text.galley.text(),
                        egui::Rect::from_min_size(text.pos, text.galley.size()),
                    )),
                    _ => None,
                })
                .collect();
            let saved = labels.iter().find(|(text, _)| *text == "Saved").unwrap().1;
            let activity = labels
                .iter()
                .find(|(text, _)| *text == "Activity")
                .unwrap()
                .1;
            let runtime = labels
                .iter()
                .find(|(text, _)| text.starts_with("t=0.00"))
                .unwrap()
                .1;
            assert!(saved.right() < activity.left());
            assert!(activity.right() < runtime.left());
            assert!(runtime.right() <= width);
            output.drop_without_applying_deltas();
        }
    }

    #[test]
    fn shell_navigation_status_is_not_presented_as_an_operation_or_mutated() {
        let ctx = egui::Context::default();
        crate::app::editor_ui::configure(&ctx);
        let status = "Active window: Scene (area 7)";
        let output = ctx.run_ui(egui::RawInput::default(), |ui| {
            status_row(ui, status, None, false, |_| {
                panic!("No activity should be drawn")
            });
        });
        assert!(!output.shapes.iter().any(|shape| matches!(&shape.shape, egui::Shape::Text(text) if text.galley.text().contains("Active window:"))));
        assert_eq!(status, "Active window: Scene (area 7)");
        output.drop_without_applying_deltas();
    }

    #[test]
    fn complete_icon_set_paints_finite_paths_inside_the_existing_hit_box() {
        use icons::Icon::*;
        for icon in [
            Play,
            Pause,
            Stop,
            Restart,
            Save,
            Move,
            Rotate,
            Scale,
            Frame,
            Snap,
            World,
            Local,
            Settings,
            Folder,
            Plus,
            Back,
            Copy,
            More,
            Object,
            Module,
            Component,
            Grid,
            List,
            Menu,
            MoreHorizontal,
            ChevronDown,
            ChevronRight,
        ] {
            let ctx = egui::Context::default();
            let bounds = egui::Rect::from_min_size(egui::Pos2::ZERO, Vec2::splat(26.));
            let output = ctx.run_ui(egui::RawInput::default(), |ui| {
                icons::paint_icon(ui.painter(), bounds, icon, TEXT)
            });
            let painted: Vec<_> = output
                .shapes
                .iter()
                .map(|shape| shape.shape.visual_bounding_rect())
                .filter(|rect| rect.is_positive())
                .collect();
            assert!(!painted.is_empty(), "{icon:?}");
            for rect in painted {
                assert!(
                    rect.is_finite() && bounds.contains_rect(rect),
                    "{icon:?}: {rect:?}"
                );
            }
            output.drop_without_applying_deltas();
        }
    }
    #[test]
    fn heading_has_its_own_strip_and_keeps_long_title_inside_narrow_dialog() {
        for width in [160., DIALOG_WIDTH] {
            let ctx = egui::Context::default();
            crate::app::editor_ui::configure(&ctx);
            let output = ctx.run_ui(egui::RawInput::default(), |ui| {
                ui.set_width(width);
                dialog_heading(ui, "Save before opening a project?");
            });
            let strip = output
                .shapes
                .iter()
                .find_map(|shape| match &shape.shape {
                    egui::Shape::Rect(rect) if rect.fill == RAISED => Some(rect),
                    _ => None,
                })
                .expect("distinct title strip");
            assert_eq!(strip.rect.height(), DIALOG_TITLE_HEIGHT);
            assert_eq!(strip.corner_radius.nw, DIALOG_RADIUS);
            assert_eq!(strip.corner_radius.sw, 0);
            let text = output
                .shapes
                .iter()
                .find_map(|shape| match &shape.shape {
                    egui::Shape::Text(text) => Some(text),
                    _ => None,
                })
                .expect("title");
            assert!((text.pos.x - strip.rect.left() - f32::from(DIALOG_BODY_PADDING)).abs() < 0.1);
            assert!(text.pos.x + text.galley.size().x <= strip.rect.right());
            output.drop_without_applying_deltas();
        }
    }
}
