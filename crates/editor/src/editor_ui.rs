//! Shared native editor geometry and vector controls. No runtime services.
use eframe::egui::{self, Color32, FontId, Pos2, Response, Stroke, TextStyle, Vec2};

pub use super::ui_kit::icons::{Icon, paint_icon, paint_icon_sized};
pub use super::ui_kit::paint_keyboard_focus;
pub use super::ui_kit::tokens::*;

pub fn compact_spacing(ui: &mut egui::Ui) {
    ui.spacing_mut().item_spacing = Vec2::splat(CHROME_GAP);
}

pub fn status_frame() -> egui::Frame {
    egui::Frame::new()
        .fill(FRAME)
        .inner_margin(egui::Margin::symmetric(STATUS_BAR_PADDING_X, 0))
}

/// The scene can be any colour. Fit the entire hint inside its visible clip
/// without adding an input target or covering the floating camera controls.
pub(crate) fn paint_scene_hint(painter: &egui::Painter, tools: &[egui::Rect], dragging: bool) {
    let area = painter.clip_rect().shrink(BLOCK_GAP);
    let padding = Vec2::new(4., 2.);
    let width = area.width() - 2. * padding.x;
    if width <= 0. || area.height() <= 2. * padding.y {
        return;
    }
    let (full, short) = if dragging {
        ("Esc: cancel · release LMB: apply", "Esc: cancel")
    } else {
        (
            "RMB: WASD fly · Q/E down/up · wheel speed · MMB orbit · Shift+MMB pan · wheel zoom · F focus",
            "RMB: fly · F focus",
        )
    };
    for label in [full, short] {
        let galley = painter.layout(
            label.to_owned(),
            FontId::proportional(SMALL_TEXT_SIZE),
            TEXT,
            width,
        );
        let size = galley.size() + 2. * padding;
        let pos = area.left_bottom() - Vec2::new(0., size.y);
        let tag = egui::Rect::from_min_size(pos, size);
        if galley.rows.len() <= 3
            && area.contains_rect(tag)
            && !tools.iter().any(|tool| tool.intersects(tag))
        {
            painter.rect_filled(tag, CHROME_GAP, CANVAS);
            painter.galley(pos + padding, galley, TEXT);
            break;
        }
    }
}

/// Allocate a render surface with both edges on the physical pixel grid.
/// The same rectangle owns image placement and pointer coordinates.
pub fn image_area(ui: &mut egui::Ui, size: Vec2, sense: egui::Sense) -> (egui::Rect, Response) {
    use egui::emath::GuiRounding as _;
    let (id, raw_rect) = ui.allocate_space(size);
    let rect = raw_rect.round_to_pixels(ui.ctx().pixels_per_point());
    (rect, ui.interact(rect, id, sense))
}

pub fn configure(ctx: &egui::Context) {
    configure_with_body_size(ctx, DEFAULT_BODY_SIZE);
}

/// Configuration seam for the unresolved 12/13/14 pt screenshot comparison.
/// No preference is persisted and the normal editor retains its 14 pt body.
pub fn configure_with_body_size(ctx: &egui::Context, body_size: f32) {
    let body_size = if body_size.is_finite() && (12. ..=14.).contains(&body_size) {
        body_size
    } else {
        DEFAULT_BODY_SIZE
    };
    let mut style = (*ctx.style_of(egui::Theme::Dark)).clone();
    style.visuals = egui::Visuals::dark();
    style.visuals.panel_fill = PANEL;
    style.visuals.window_fill = FRAME;
    style.visuals.window_stroke = Stroke::new(1., SELECTION);
    style.visuals.window_corner_radius = DIALOG_RADIUS.into();
    style.visuals.menu_corner_radius = CONTROL_RADIUS.into();
    style.visuals.extreme_bg_color = CANVAS;
    style.visuals.text_edit_bg_color = Some(CANVAS);
    style.visuals.code_bg_color = CANVAS;
    style.visuals.faint_bg_color = RAISED;
    style.visuals.override_text_color = Some(TEXT);
    style.visuals.weak_text_color = Some(SECONDARY);
    style.visuals.hyperlink_color = LINK;
    style.visuals.warn_fg_color = WARNING;
    style.visuals.error_fg_color = ERROR;
    style.visuals.selection.bg_fill = SELECTION;
    // egui also uses selection.stroke as the selected button/text foreground.
    // Keyboard focus belongs to the active widget border, not this text colour.
    style.visuals.selection.stroke = Stroke::new(2., TEXT);
    for widget in [
        &mut style.visuals.widgets.inactive,
        &mut style.visuals.widgets.hovered,
        &mut style.visuals.widgets.active,
    ] {
        widget.bg_fill = CANVAS;
        widget.weak_bg_fill = Color32::TRANSPARENT;
        widget.bg_stroke = Stroke::new(1., CONTROL_BORDER);
        widget.fg_stroke = Stroke::new(1., TEXT);
        widget.corner_radius = CONTROL_RADIUS.into();
    }
    style.visuals.widgets.hovered.bg_fill = SELECTION;
    style.visuals.widgets.hovered.weak_bg_fill = SELECTION;
    style.visuals.widgets.active.bg_fill = SELECTION;
    style.visuals.widgets.active.weak_bg_fill = SELECTION;
    style.visuals.widgets.active.bg_stroke = Stroke::new(2., FOCUS);
    style.visuals.widgets.noninteractive.bg_fill = PANEL;
    style.visuals.widgets.noninteractive.weak_bg_fill = Color32::TRANSPARENT;
    style.visuals.widgets.noninteractive.bg_stroke = Stroke::new(1., HAIRLINE);
    style.visuals.widgets.noninteractive.fg_stroke.color = TEXT;
    style.visuals.widgets.noninteractive.corner_radius = CONTROL_RADIUS.into();
    style.visuals.widgets.open = style.visuals.widgets.active;
    style.spacing.item_spacing = Vec2::splat(BLOCK_GAP);
    style.spacing.button_padding = Vec2::new(BUTTON_PADDING_X, 2.);
    style.spacing.interact_size.y = BUTTON_HEIGHT;
    style.spacing.menu_spacing = 4.;
    // Floating handles are transparent at rest by default. Keep the whole
    // hover target outside the last input even before the pointer arrives.
    style.spacing.scroll = egui::style::ScrollStyle {
        bar_width: 8.,
        floating_allocated_width: 10.,
        floating_width: 4.,
        dormant_handle_opacity: 0.55,
        active_handle_opacity: 0.75,
        ..egui::style::ScrollStyle::floating()
    };
    style
        .text_styles
        .insert(TextStyle::Body, FontId::proportional(body_size));
    style
        .text_styles
        .insert(TextStyle::Button, FontId::proportional(body_size));
    style
        .text_styles
        .insert(TextStyle::Small, FontId::proportional(SMALL_TEXT_SIZE));
    style
        .text_styles
        .insert(TextStyle::Heading, FontId::proportional(HEADING_TEXT_SIZE));
    style
        .text_styles
        .insert(TextStyle::Monospace, FontId::monospace(CODE_TEXT_SIZE));
    ctx.set_style_of(egui::Theme::Dark, style);
    ctx.set_theme(egui::ThemePreference::Dark);
}

#[derive(Clone, Default)]
struct IconHelpState {
    dismissed: bool,
    rect: Option<egui::Rect>,
}

pub fn icon_button(
    ui: &mut egui::Ui,
    icon: Icon,
    label: &str,
    enabled: bool,
    selected: bool,
) -> Response {
    icon_button_sized(ui, icon, label, enabled, selected, 32.)
}
pub fn icon_button_sized(
    ui: &mut egui::Ui,
    icon: Icon,
    label: &str,
    enabled: bool,
    selected: bool,
    size: f32,
) -> Response {
    let enabled = enabled && ui.is_enabled();
    let response = ui.add_enabled(
        enabled,
        egui::Button::new("")
            .min_size(Vec2::splat(size))
            .selected(selected),
    );
    response.widget_info(|| {
        egui::WidgetInfo::selected(egui::WidgetType::Button, enabled, selected, label)
    });
    paint_icon(
        ui.painter(),
        response.rect.shrink(6.),
        icon,
        if enabled {
            icon.type_color().unwrap_or(TEXT)
        } else {
            DISABLED
        },
    );
    // Disabled commands still have a keyboard-reachable explanation. The
    // wrapper owns help/focus only and can never activate the command.
    let help = if enabled {
        response.clone()
    } else {
        ui.interact(
            response.rect,
            response.id.with("help"),
            egui::Sense::focusable_noninteractive(),
        )
    };
    if !enabled {
        help.widget_info(|| {
            egui::WidgetInfo::labeled(
                egui::WidgetType::Label,
                ui.is_enabled(),
                format!("Help: {label}"),
            )
        });
    }
    // Availability changes keep the same help identity and dismissed state.
    let state_id = response.id.with("help-state");
    let mut state = ui
        .ctx()
        .data(|data| data.get_temp::<IconHelpState>(state_id))
        .unwrap_or_default();
    let focused = help.has_focus();
    let pointer = ui.input(|i| i.pointer.hover_pos());
    let in_tooltip = state
        .rect
        .is_some_and(|r| pointer.is_some_and(|p| r.expand(8.).contains(p)));
    let active = focused || response.contains_pointer() || in_tooltip;
    if !active {
        state = IconHelpState::default();
    }
    if active && ui.input(|i| i.key_pressed(egui::Key::Escape)) {
        state.dismissed = true;
    }
    if focused {
        ui.painter().rect_stroke(
            response.rect.shrink(1.),
            CONTROL_RADIUS,
            Stroke::new(2., FOCUS),
            egui::StrokeKind::Inside,
        );
    }
    if !state.dismissed {
        let mut tooltip = if focused {
            egui::Tooltip::for_widget(&response)
        } else if enabled {
            egui::Tooltip::for_enabled(&response)
        } else {
            egui::Tooltip::for_disabled(&response)
        }
        .width(320.)
        .gap(8.);
        tooltip.popup = tooltip
            .popup
            .frame(egui::Frame::popup(ui.style()).inner_margin(8));
        if let Some(shown) = tooltip.show(|ui| {
            ui.style_mut().interaction.selectable_labels = true;
            ui.label(label);
        }) {
            state.rect = Some(shown.response.rect);
        }
    }
    ui.ctx().data_mut(|data| {
        if active {
            data.insert_temp(state_id, state);
        } else {
            data.remove::<IconHelpState>(state_id);
        }
    });
    response
}

pub fn section(ui: &mut egui::Ui, title: &str) {
    ui.add_space(BLOCK_GAP);
    super::ui_kit::section_strip(ui, title);
    ui.add_space(BLOCK_GAP);
}

pub fn two_line_row(
    ui: &mut egui::Ui,
    title: &str,
    subtitle: &str,
    selected: bool,
    icon: Icon,
) -> Response {
    let (rect, response) =
        ui.allocate_exact_size(Vec2::new(ui.available_width(), 56.), egui::Sense::click());
    response.widget_info(|| {
        egui::WidgetInfo::selected(
            egui::WidgetType::SelectableLabel,
            ui.is_enabled(),
            selected,
            title,
        )
    });
    super::ui_kit::list_row(ui, &response, selected);
    paint_icon(
        ui.painter(),
        egui::Rect::from_center_size(
            Pos2::new(rect.left() + 16., rect.center().y),
            Vec2::splat(ICON_SIZE),
        ),
        icon,
        icon.type_color().unwrap_or(SECONDARY),
    );
    for (text, font, y, color) in [
        (title, TextStyle::Body.resolve(ui.style()), 9., TEXT),
        (
            subtitle,
            TextStyle::Small.resolve(ui.style()),
            31.,
            SECONDARY,
        ),
    ] {
        let mut job = egui::text::LayoutJob::simple_singleline(text.into(), font, color);
        job.wrap.max_width = (rect.width() - 48.).max(1.);
        job.wrap.max_rows = 1;
        job.wrap.break_anywhere = true;
        let galley = ui.painter().layout_job(job);
        ui.painter()
            .galley(rect.left_top() + Vec2::new(36., y), galley, color);
    }
    response
}

pub fn type_label(ui: &mut egui::Ui, icon: Icon, text: &str, selected: bool) -> Response {
    let (rect, response) =
        ui.allocate_at_least(Vec2::new(ui.available_width(), 28.), egui::Sense::click());
    response.widget_info(|| {
        egui::WidgetInfo::selected(
            egui::WidgetType::SelectableLabel,
            ui.is_enabled(),
            selected,
            text,
        )
    });
    super::ui_kit::list_row(ui, &response, selected);
    paint_icon(
        ui.painter(),
        egui::Rect::from_center_size(
            Pos2::new(rect.left() + 16., rect.center().y),
            Vec2::splat(24.),
        ),
        icon,
        icon.type_color().unwrap_or(SECONDARY),
    );
    let mut job = egui::text::LayoutJob::simple_singleline(
        text.into(),
        TextStyle::Body.resolve(ui.style()),
        TEXT,
    );
    job.wrap.max_width = (rect.width() - 44.).max(1.);
    job.wrap.max_rows = 1;
    job.wrap.break_anywhere = true;
    let galley = ui.painter().layout_job(job);
    ui.painter().galley(
        Pos2::new(rect.left() + 36., rect.center().y - galley.size().y * 0.5),
        galley,
        TEXT,
    );
    response.on_hover_text(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn contrast(foreground: Color32, background: Color32) -> f64 {
        let luminance = |color: Color32| {
            let linear = |channel: u8| {
                let value = f64::from(channel) / 255.;
                if value <= 0.04045 {
                    value / 12.92
                } else {
                    ((value + 0.055) / 1.055).powf(2.4)
                }
            };
            0.2126 * linear(color.r()) + 0.7152 * linear(color.g()) + 0.0722 * linear(color.b())
        };
        assert_eq!(foreground.a(), 255);
        assert_eq!(background.a(), 255);
        let (a, b) = (luminance(foreground), luminance(background));
        (a.max(b) + 0.05) / (a.min(b) + 0.05)
    }

    #[test]
    fn scene_hint_fits_the_visible_team_pane_and_stays_readable_on_a_light_scene() {
        for (width, height, scale, dragging) in [
            (456., 503., 1., false),
            (456., 503., 1.5, false),
            (522., 164., 1.5, false),
            (1100., 560., 1., false),
            (186., 115., 1.5, true),
        ] {
            let ctx = egui::Context::default();
            configure(&ctx);
            ctx.set_pixels_per_point(scale);
            let pane = egui::Rect::from_min_size(Pos2::new(5., 70.), Vec2::new(width, height));
            let tools = egui::Rect::from_min_size(pane.min, Vec2::new(120., 36.));
            let output = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        Pos2::ZERO,
                        Vec2::new(1280., 800.),
                    )),
                    ..Default::default()
                },
                |ui| {
                    let painter = ui.painter().with_clip_rect(pane);
                    painter.rect_filled(pane, 0., Color32::WHITE);
                    paint_scene_hint(&painter, &[tools], dragging);
                },
            );
            let tag = output
                .shapes
                .iter()
                .find_map(|s| match &s.shape {
                    egui::Shape::Rect(b) if b.fill == CANVAS => Some(b.rect),
                    _ => None,
                })
                .expect("opaque scene hint backing");
            let text = output
                .shapes
                .iter()
                .find_map(|s| match &s.shape {
                    egui::Shape::Text(t)
                        if t.galley
                            .text()
                            .starts_with(if dragging { "Esc:" } else { "RMB:" }) =>
                    {
                        Some(t)
                    }
                    _ => None,
                })
                .expect("camera or gesture hint");
            assert!(tag.contains_rect(text.galley.rect.translate(text.pos.to_vec2())));
            assert!(pane.shrink(4.).contains_rect(tag) && !tools.intersects(tag));
            assert!(contrast(text.galley.job.sections[0].format.color, CANVAS) >= 4.5);
            if dragging {
                assert!(text.galley.text().contains("release LMB: apply"));
            } else {
                assert!(text.galley.text().contains("Shift+MMB pan"));
                assert!(text.galley.text().ends_with("F focus"));
                if width == 456. {
                    assert!(
                        text.galley.rows.len() > 1,
                        "Team's narrow pane needs a second line"
                    );
                }
            }
            output.drop_without_applying_deltas();
        }
    }

    #[test]
    fn islands_selected_controls_paint_readable_text_and_distinct_keyboard_focus() {
        for kind in 0..4 {
            let ctx = egui::Context::default();
            configure(&ctx);
            let mut response = None;
            let draw = |ui: &mut egui::Ui| match kind {
                0 => ui.selectable_label(true, "Selected control"),
                1 => two_line_row(ui, "Selected control", "Details", true, Icon::Module),
                2 => type_label(ui, Icon::Folder, "Selected control", true),
                _ => icon_button(ui, Icon::Play, "Selected control", true, true),
            };
            let input = || egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(Pos2::ZERO, Vec2::new(480., 240.))),
                focused: true,
                ..Default::default()
            };
            ctx.run_ui(input(), |ui| response = Some(draw(ui)))
                .drop_without_applying_deltas();
            let id = response.take().unwrap().id;
            ctx.memory_mut(|memory| memory.request_focus(id));
            let output = ctx.run_ui(input(), |ui| {
                response = Some(draw(ui));
            });
            let response = response.unwrap();
            assert!(response.has_focus(), "control {kind}");
            let background = output.shapes.iter().find_map(|shape| match &shape.shape {
                egui::Shape::Rect(rect)
                    if rect.fill == SELECTION && rect.rect.contains(response.rect.center()) =>
                {
                    Some(rect.fill)
                }
                _ => None,
            });
            let background = background.expect("The actual selected background must be painted");
            let focus = output.shapes.iter().find_map(|shape| match &shape.shape {
                egui::Shape::Rect(rect)
                    if rect.stroke.color == FOCUS
                        && response.rect.expand(2.).contains_rect(rect.rect) =>
                {
                    Some(rect.stroke.color)
                }
                _ => None,
            });
            assert!(contrast(focus.expect("Painted focus ring"), background) >= 3.);
            if kind != 3 {
                let text = output.shapes.iter().find_map(|shape| match &shape.shape {
                    egui::Shape::Text(text) if text.galley.text() == "Selected control" => {
                        let color = text.galley.job.sections[0].format.color;
                        Some(
                            text.override_text_color
                                .unwrap_or(if color == Color32::PLACEHOLDER {
                                    text.fallback_color
                                } else {
                                    color
                                }),
                        )
                    }
                    _ => None,
                });
                assert!(contrast(text.expect("Painted selected text"), background) >= 4.5);
            }
            output.drop_without_applying_deltas();
        }
        // Primary buttons use a white inset marker over the darker blue fill.
        assert!(contrast(ON_ACCENT, ACCENT) >= 4.5);
    }

    #[test]
    fn islands_configuration_keeps_font_choice_and_zoom_separate() {
        let ctx = egui::Context::default();
        ctx.set_zoom_factor(1.5);
        ctx.run_ui(egui::RawInput::default(), |_| {})
            .drop_without_applying_deltas();
        for size in [12., 13., 14., f32::NAN, 0., 100.] {
            configure_with_body_size(&ctx, size);
            let expected = if (12. ..=14.).contains(&size) {
                size
            } else {
                DEFAULT_BODY_SIZE
            };
            let style = ctx.style_of(egui::Theme::Dark);
            assert_eq!(style.text_styles[&TextStyle::Body].size, expected);
            assert_eq!(style.text_styles[&TextStyle::Button].size, expected);
            assert_eq!(ctx.zoom_factor(), 1.5);
        }
        configure(&ctx);
        assert_eq!(
            ctx.style_of(egui::Theme::Dark).text_styles[&TextStyle::Body].size,
            14.
        );
    }

    #[test]
    fn islands_visuals_match_the_design_tokens() {
        let tokens: serde_json::Value =
            serde_json::from_str(include_str!("../../../docs/editor-ui-islands-tokens.json"))
                .unwrap();
        let ctx = egui::Context::default();
        configure(&ctx);
        let style = ctx.style_of(egui::Theme::Dark);
        let visuals = &style.visuals;
        for (token, actual) in [
            ("frame", visuals.window_fill),
            ("island", visuals.panel_fill),
            ("strip", visuals.faint_bg_color),
            ("field", visuals.text_edit_bg_color()),
            ("control_border", visuals.widgets.inactive.bg_stroke.color),
            ("selection", visuals.selection.bg_fill),
            ("text", visuals.selection.stroke.color),
            ("link", visuals.widgets.active.bg_stroke.color),
            ("on_accent", ON_ACCENT),
            ("text", visuals.text_color()),
            ("text_muted", visuals.weak_text_color()),
            ("link", visuals.hyperlink_color),
            ("warning", visuals.warn_fg_color),
            ("error", visuals.error_fg_color),
        ] {
            let expected = tokens["color"][token]["value"].as_str().unwrap();
            assert_eq!(
                format!("#{:02X}{:02X}{:02X}", actual.r(), actual.g(), actual.b()),
                expected,
                "{token}"
            );
        }
        assert_eq!(visuals.widgets.inactive.weak_bg_fill, Color32::TRANSPARENT);
        assert_eq!(visuals.widgets.open, visuals.widgets.active);
        assert_eq!(
            visuals.widgets.inactive.corner_radius,
            egui::CornerRadius::same(tokens["shape"]["control_radius"].as_u64().unwrap() as u8)
        );
        assert_eq!(
            style.spacing.interact_size.y,
            tokens["metrics"]["button_height"].as_f64().unwrap() as f32
        );
    }

    #[test]
    fn escape_dismisses_hover_and_focus_help_until_both_leave() {
        for enabled in [true, false] {
            let ctx = egui::Context::default();
            configure(&ctx);
            ctx.all_styles_mut(|s| {
                s.animation_time = 0.;
                s.interaction.tooltip_delay = 0.;
            });
            let mut time = 0.;
            let mut frame = |events| {
                time += 0.2;
                let mut response = None;
                let output = ctx.run_ui(
                    egui::RawInput {
                        time: Some(time),
                        screen_rect: Some(egui::Rect::from_min_size(
                            Pos2::ZERO,
                            Vec2::new(480., 240.),
                        )),
                        events,
                        ..Default::default()
                    },
                    |ui| {
                        response = Some(icon_button(ui, Icon::Play, "Action help", enabled, false));
                    },
                );
                let shown = output.shapes.iter().any(
                    |s| matches!(&s.shape,egui::Shape::Text(t) if t.galley.text()=="Action help"),
                );
                output.drop_without_applying_deltas();
                (shown, response.unwrap())
            };
            let (_, response) = frame(vec![]);
            let point = response.rect.center();
            frame(vec![egui::Event::PointerMoved(point)]);
            frame(vec![]);
            let (shown, _) = frame(vec![]);
            assert!(shown, "Hover help must be reachable");
            let focus = if enabled {
                response.id
            } else {
                response.id.with("help")
            };
            ctx.memory_mut(|m| m.request_focus(focus));
            let (shown, _) = frame(vec![]);
            assert!(shown, "Focused help must remain visible, enabled={enabled}");
            let event = |pressed| egui::Event::Key {
                key: egui::Key::Escape,
                physical_key: None,
                pressed,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            };
            assert!(!frame(vec![event(true)]).0);
            assert!(
                !frame(vec![event(false)]).0,
                "Hover must not reopen dismissed focus help"
            );
            assert!(!frame(vec![]).0);
            ctx.memory_mut(|m| m.surrender_focus(focus));
            assert!(!frame(vec![]).0, "Hover-only channel must stay dismissed");
            frame(vec![egui::Event::PointerMoved(point + Vec2::splat(180.))]);
            frame(vec![egui::Event::PointerMoved(point)]);
            frame(vec![]);
            assert!(frame(vec![]).0, "Leaving both channels re-enables help");
        }
    }
    #[test]
    fn focused_icon_help_and_disabled_help_wrapper_do_not_reenter_context_lock() {
        let ctx = egui::Context::default();
        configure(&ctx);
        let mut enabled_id = None;
        let mut disabled_id = None;
        for pass in 0..4 {
            if pass == 1 {
                ctx.memory_mut(|m| m.request_focus(enabled_id.unwrap()));
            }
            if pass == 2 {
                ctx.memory_mut(|m| m.request_focus(disabled_id.unwrap()));
            }
            ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(Pos2::ZERO, Vec2::new(480., 240.))),
                    ..Default::default()
                },
                |ui| {
                    ui.horizontal(|ui| {
                        let response =
                            icon_button(ui, Icon::Play, "Play · run a copy", true, false);
                        assert_eq!(response.rect.size(), Vec2::splat(32.));
                        enabled_id = Some(response.id);
                        let response =
                            icon_button(ui, Icon::Stop, "Stop · no Play session", false, false);
                        assert!(!response.clicked());
                        disabled_id = Some(response.id.with("help"));
                    });
                },
            )
            .drop_without_applying_deltas();
        }
    }
}
