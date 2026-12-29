//! Game-owned code shared by two independent binaries.
pub mod counter;
use module_engine_core::CompositionContext;
use std::path::Path;

// The bootstrap writes this file before Cargo is invoked. Each project owns its
// pin independently; neither runtime launch nor Cargo searches for the engine.
pub const SDK_PIN: &str = include_str!("../sdk.lock.json");

pub fn composition(root: &Path) -> Result<CompositionContext, String> {
    module_engine_player::composition_with(root, |_, systems| {
        systems.enable_system_access_checks();
        counter::install(systems)
    })
}

/// These callbacks belong to the game that supplies them to the Player.
pub fn presentation() -> module_engine_player::presentations::UiContribution {
    use module_engine_player::presentations::{UiContribution, egui};
    UiContribution {
        id: counter::PRESENTATION,
        input: |ui, response, _, _, _| {
            let mut input = module_engine_core::GameInput::default();
            if ui.ctx().egui_wants_keyboard_input() && !response.has_focus() {
                return input;
            }
            ui.input(|keys| {
                if keys.focused {
                    for event in &keys.events {
                        if let egui::Event::Key {
                            key,
                            pressed: true,
                            repeat: false,
                            ..
                        } = event
                        {
                            match key {
                                egui::Key::Space => {
                                    input.actions.insert(counter::BOOST.into());
                                }
                                egui::Key::R => input.restart = true,
                                _ => {}
                            }
                        }
                    }
                }
            });
            input
        },
        hud: |ui, rect, state, _, _| {
            let value = state
                .module_data
                .get(counter::PRESENTATION)
                .and_then(serde_json::Value::as_u64)
                .unwrap_or(0);
            let painter = ui.painter().with_clip_rect(rect.intersect(ui.clip_rect()));
            let origin = rect.min + egui::vec2(16., 16.);
            painter.rect_filled(
                egui::Rect::from_min_size(origin, egui::vec2(242., 76.)),
                8.,
                egui::Color32::from_rgb(18, 25, 36),
            );
            painter.text(
                origin + egui::vec2(14., 10.),
                egui::Align2::LEFT_TOP,
                format!("Counter {value}"),
                egui::FontId::monospace(20.),
                egui::Color32::WHITE,
            );
            painter.text(
                origin + egui::vec2(14., 43.),
                egui::Align2::LEFT_TOP,
                "Space +60     R Restart",
                egui::FontId::monospace(14.),
                egui::Color32::from_rgb(161, 211, 255),
            );
            false
        },
        controls: None,
        controls_with_status: None,
        preview_aim: None,
        has_input: None,
        capture_input: None,
    }
}
