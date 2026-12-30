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
    egui::Frame::new()
        .fill(SELECTION)
        .corner_radius(BADGE_RADIUS)
        .inner_margin(egui::Margin::symmetric(BADGE_PADDING_X, 0))
        .show(ui, |ui| {
            ui.set_min_height(BADGE_HEIGHT);
            ui.label(egui::RichText::new(text).color(TEXT))
        })
        .response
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
}
