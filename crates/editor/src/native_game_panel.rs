//! Explicit runtime connection; independent of the authored Project and Play.
#[cfg(feature = "verification")]
pub(crate) mod verification;

use eframe::egui;
use module_engine_host::native_link::{Action, Client, Inspection, Outcome, Revision, View};

#[derive(Default)]
pub(crate) struct NativeGamePanel {
    pub(crate) open: bool,
    ticket: String,
    allow: bool,
    client: Option<Client>,
    view: View,
    selected: Option<u64>,
    object_id: String,
    debug: bool,
    error: Option<String>,
    draft: Option<ColorDraft>,
    submitted_color: Option<u64>,
    generation: Option<u64>,
}

struct ColorDraft {
    id: u64,
    expected: Revision,
    color: [u8; 4],
    dirty: bool,
}

impl NativeGamePanel {
    fn connect(&mut self) {
        if !self.allow || self.ticket.trim().is_empty() || self.client.is_some() {
            return;
        }
        match Client::connect(self.ticket.trim()) {
            Ok(client) => {
                self.client = Some(client);
                self.error = None;
                self.allow = false;
                self.ticket.clear();
            }
            Err(error) => self.error = Some(error),
        }
    }

    fn disconnect(&mut self) {
        self.client = None;
        self.view = View::default();
        self.selected = None;
        self.object_id.clear();
        self.debug = false;
        self.error = None;
        self.draft = None;
        self.submitted_color = None;
        self.generation = None;
        self.allow = false;
        self.ticket.clear();
    }

    fn sync_inspection(&mut self, state: &Inspection) {
        if self.generation != Some(state.revision.generation) {
            self.generation = Some(state.revision.generation);
            self.draft = None;
        }
        match state
            .object
            .as_ref()
            .filter(|o| Some(o.id) == self.selected)
        {
            Some(object) => {
                if self
                    .draft
                    .as_ref()
                    .is_none_or(|draft| draft.id != object.id || !draft.dirty)
                {
                    self.draft = Some(ColorDraft {
                        id: object.id,
                        expected: state.revision,
                        color: object.color,
                        dirty: false,
                    });
                }
            }
            None => self.draft = None,
        }
    }

    fn submit(&mut self, expected: Revision, action: Action) {
        if let Some(client) = &self.client {
            match client.submit(expected, action) {
                Ok(seq) => {
                    self.error = None;
                    if matches!(action, Action::SetColor { .. }) {
                        self.submitted_color = Some(seq);
                    }
                }
                Err(error) => self.error = Some(error),
            }
        }
    }

    fn receive(&mut self, view: View) {
        // A slow UI can miss the invalidation between Applied and the fresh
        // sample. Retire only the draft for this exact successful command.
        if let Some(receipt) = &view.receipt
            && self.submitted_color == Some(receipt.seq)
            && !matches!(receipt.outcome, Outcome::Queued | Outcome::Accepted)
        {
            self.submitted_color = None;
            if matches!(receipt.outcome, Outcome::Applied(_)) {
                self.draft = None;
            }
        }
        if let Some(state) = &view.state {
            self.sync_inspection(state);
        } else {
            self.draft = None;
        }
        self.view = view;
    }

    fn command_pending(&self) -> bool {
        self.view
            .receipt
            .as_ref()
            .is_some_and(|receipt| matches!(receipt.outcome, Outcome::Queued | Outcome::Accepted))
    }

    pub(crate) fn show(&mut self, ctx: &egui::Context) {
        if !self.open {
            return;
        }
        if let Some(client) = &self.client {
            self.receive(client.view());
        }
        let mut open = self.open;
        egui::Window::new("Native Game")
            .id(egui::Id::new("native-game-attachment"))
            .open(&mut open)
            .default_width(480.)
            .show(ctx, |ui| self.ui(ui));
        self.open = open;
        if !open {
            self.disconnect();
        } else if self.client.is_some() {
            ctx.request_repaint_after(std::time::Duration::from_millis(100));
        }
    }

    fn ui(&mut self, ui: &mut egui::Ui) {
        ui.label("The game keeps its own window. This connection does not edit the project or control Editor Play.");
        if self.client.is_none() {
            ui.label("Paste the local connection ticket explicitly granted by NativeGarden.");
            ui.add(
                egui::TextEdit::singleline(&mut self.ticket)
                    .password(true)
                    .char_limit(512)
                    .hint_text("Connection ticket"),
            );
            ui.checkbox(&mut self.allow, "Allow this local runtime connection");
            if ui
                .add_enabled(
                    self.allow && !self.ticket.trim().is_empty(),
                    egui::Button::new("Connect"),
                )
                .clicked()
            {
                self.connect();
            }
        } else {
            ui.horizontal(|ui| {
                ui.label(if self.view.connected {
                    "Connected"
                } else {
                    "Connecting… Waiting for live state"
                });
                if ui.button("Disconnect").clicked() {
                    self.disconnect();
                }
                if ui.button("Refresh objects").clicked()
                    && let Some(client) = &self.client
                {
                    self.error = client.refresh().err();
                }
            });
        }
        if let Some(error) = self.error.as_ref().or(self.view.error.as_ref()) {
            ui.colored_label(egui::Color32::LIGHT_RED, error);
        }
        if let Some(receipt) = &self.view.receipt {
            ui.label(format!("Command {}: {:?}", receipt.seq, receipt.outcome));
            ui.small("The client retries an unacknowledged command with the same identity after reconnecting.");
        }
        let Some(state) = self.view.state.clone().filter(|_| self.view.connected) else {
            return;
        };
        ui.separator();
        ui.label(format!(
            "Game {} · generation {} · tick {} · edit {}",
            self.view.game_id, state.revision.generation, state.revision.tick, state.revision.edit
        ));
        if state.closing_for_save {
            ui.label("Waiting for saves. Cancel closing in the game to enable changes.");
        }
        let blocked = self.command_pending() || state.closing_for_save;
        ui.horizontal(|ui| {
            if ui
                .add_enabled(!blocked && !state.paused, egui::Button::new("Pause"))
                .clicked()
            {
                self.submit(state.revision, Action::Pause);
            }
            if ui
                .add_enabled(!blocked && state.paused, egui::Button::new("Resume"))
                .clicked()
            {
                self.submit(state.revision, Action::Resume);
            }
            if ui
                .add_enabled(
                    !blocked,
                    egui::Button::new(if state.profiling {
                        "Stop profiling"
                    } else {
                        "Request profile"
                    }),
                )
                .clicked()
            {
                self.submit(state.revision, Action::Profile(!state.profiling));
            }
        });
        let before = self.selected;
        let previous_debug = self.debug;
        egui::ComboBox::from_id_salt("native-game-object")
            .selected_text(
                self.selected
                    .and_then(|id| {
                        state
                            .objects
                            .iter()
                            .find(|(object, _)| *object == id)
                            .map(|(_, name)| name.as_str())
                    })
                    .unwrap_or("Select live object"),
            )
            .show_ui(ui, |ui| {
                ui.selectable_value(&mut self.selected, None, "No object");
                for (id, name) in &state.objects {
                    ui.selectable_value(&mut self.selected, Some(*id), format!("{name} ({id})"));
                }
            });
        ui.horizontal(|ui| {
            ui.label("Object ID");
            ui.add(
                egui::TextEdit::singleline(&mut self.object_id)
                    .desired_width(120.)
                    .char_limit(20),
            );
            if ui.button("Inspect ID").clicked() {
                match self.object_id.trim().parse::<u64>() {
                    Ok(id) => self.selected = Some(id),
                    Err(_) => self.error = Some("Enter a valid unsigned object ID".into()),
                }
            }
        });
        let debug_changed = ui
            .checkbox(&mut self.debug, "Request debug information")
            .changed();
        if (before != self.selected || debug_changed)
            && let Some(client) = &self.client
        {
            match client.select(self.selected, self.debug) {
                Ok(()) => {
                    self.draft = None;
                    self.error = None;
                }
                Err(error) => {
                    self.selected = before;
                    self.debug = previous_debug;
                    self.error = Some(error);
                }
            }
        }
        ui.heading("Live Inspector");
        if let Some(object) = state
            .object
            .as_ref()
            .filter(|object| Some(object.id) == self.selected)
        {
            ui.label(format!("{} ({})", object.name, object.id));
            ui.label(format!("Position: {:?}", object.position));
            let mut apply = None;
            if let Some(draft) = &mut self.draft {
                ui.add_enabled_ui(state.paused && !blocked, |ui| {
                    if ui
                        .color_edit_button_srgba_unmultiplied(&mut draft.color)
                        .changed()
                    {
                        draft.dirty = true;
                    }
                    if ui
                        .add_enabled(draft.dirty, egui::Button::new("Apply live color"))
                        .clicked()
                    {
                        apply = Some((
                            draft.expected,
                            Action::SetColor {
                                id: draft.id,
                                color: draft.color,
                            },
                        ));
                    }
                });
            }
            if !state.paused {
                ui.small("Pause the game to change its live color.");
            }
            if ui
                .add_enabled(
                    !self.command_pending(),
                    egui::Button::new("Reload live value"),
                )
                .clicked()
            {
                self.draft = None;
                self.sync_inspection(&state);
            }
            if let Some((revision, action)) = apply {
                self.submit(revision, action);
            }
        } else {
            ui.label("Waiting for the selected object revision.");
        }
        if let Some(debug) = &state.debug {
            ui.collapsing("Debug", |ui| {
                ui.monospace(debug);
            });
        }
        if let Some(profile) = &state.profile {
            ui.collapsing("Profile", |ui| {
                ui.monospace(profile);
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Real egui layout, loopback client and game owner. No OS window or GPU surface.
    #[cfg(feature = "g1")]
    #[test]
    fn native_panel_tracks_a_live_garden_and_reconnects_without_a_stale_selection() {
        use crate::game_worker::GameWorker;
        use module_engine_editor_composition::g1::action_input;
        use std::time::{Duration, Instant};

        const PAWN: u64 = 900001;
        const COLOR: [u8; 4] = [21, 43, 65, 255];

        fn inspect(
            ctx: &egui::Context,
            panel: &mut NativeGamePanel,
            ready: impl Fn(&Inspection) -> bool,
        ) -> Inspection {
            let deadline = Instant::now() + Duration::from_secs(5);
            loop {
                let mut frame = ctx.run_ui(egui::RawInput::default(), |ui| panel.show(ui.ctx()));
                frame.textures_delta.clear();
                assert!(panel.error.is_none(), "Panel rejected the operation");
                if panel.view.connected
                    && !panel.command_pending()
                    && let Some(state) = panel.view.state.as_ref().filter(|state| ready(state))
                {
                    let position = state
                        .object
                        .as_ref()
                        .map(|o| format!("Position: {:?}", o.position));
                    let shown = frame.shapes.iter().any(|s| {
                        matches!(&s.shape, egui::Shape::Text(t) if Some(t.galley.text()) == position.as_deref())
                    });
                    if position.is_none() || shown {
                        return state.clone();
                    }
                }
                assert!(
                    Instant::now() < deadline,
                    "Missing live Inspector state or label"
                );
                std::thread::sleep(Duration::from_millis(10));
            }
        }

        fn select_pawn(panel: &mut NativeGamePanel) {
            panel.selected = Some(PAWN);
            panel
                .client
                .as_ref()
                .unwrap()
                .select(panel.selected, false)
                .unwrap();
        }

        let root = module_engine_vulkan::resource_root();
        let source = crate::game_templates::g1_document();
        let document = crate::runtime_delivery::prepare(&source, &root).unwrap();
        let features = crate::game_package::selected_features(&document, &root).unwrap();
        let names: Vec<_> = features.iter().map(String::as_str).collect();
        let mut host = crate::schedule_replay::host(&root, document, &names, false);
        let (port, ticket) = module_engine_host::native_link::serve().unwrap();
        host.attach_native_editor(port).unwrap();
        let worker = GameWorker::spawn(host, None);
        let ctx = egui::Context::default();
        let mut panel = NativeGamePanel {
            open: true,
            ticket: ticket.clone(),
            allow: true,
            ..Default::default()
        };
        panel.connect();
        assert!(panel.ticket.is_empty() && !panel.allow);
        select_pawn(&mut panel);
        let start = inspect(&ctx, &mut panel, |s| s.paused && s.object.is_some());
        assert_eq!(start.object.unwrap().position, [0., 0.42, 1.]);
        panel.submit(start.revision, Action::Resume);
        inspect(&ctx, &mut panel, |s| !s.paused && s.revision.tick > 0);
        for action in ["g1.play", "g1.north"] {
            let deadline = Instant::now() + Duration::from_secs(2);
            while worker.submit_input(action_input(action)).is_err() {
                assert!(Instant::now() < deadline, "Game input was never accepted");
                std::thread::yield_now();
            }
        }
        let moved = inspect(&ctx, &mut panel, |s| {
            s.object
                .as_ref()
                .is_some_and(|o| o.id == PAWN && o.position == [0., 0.42, 0.])
        });
        panel.submit(moved.revision, Action::Pause);
        let paused = inspect(&ctx, &mut panel, |s| s.paused && s.object.is_some());
        let draft = panel.draft.as_mut().unwrap();
        assert_ne!(draft.color, COLOR);
        draft.color = COLOR;
        draft.dirty = true;
        panel.submit(
            paused.revision,
            Action::SetColor {
                id: PAWN,
                color: COLOR,
            },
        );
        let changed = inspect(&ctx, &mut panel, |s| {
            s.object.as_ref().is_some_and(|o| o.color == COLOR)
        });
        assert_eq!(paused.revision.tick, changed.revision.tick);
        assert_eq!(changed.revision.edit, paused.revision.edit + 1);
        assert!(!panel.draft.as_ref().unwrap().dirty);
        let receipt = panel.view.receipt.as_ref().unwrap();
        assert_eq!(receipt.outcome, Outcome::Applied(changed.revision));

        panel.disconnect();
        panel.ticket = ticket;
        panel.allow = true;
        panel.connect();
        let fresh = inspect(&ctx, &mut panel, |s| s.paused && !s.objects.is_empty());
        assert!(fresh.object.is_none() && panel.selected.is_none() && panel.draft.is_none());
        assert_eq!(fresh.revision, changed.revision);
        select_pawn(&mut panel);
        let selected = inspect(&ctx, &mut panel, |s| s.object.is_some());
        assert_eq!(selected.object, changed.object);
        panel.submit(selected.revision, Action::Resume);
        inspect(&ctx, &mut panel, |s| {
            !s.paused && s.revision.tick > selected.revision.tick
        });
        panel.disconnect();
        worker.shutdown();
    }

    #[test]
    fn connection_requires_explicit_runtime_intent() {
        let panel = NativeGamePanel::default();
        assert!(!panel.open && !panel.allow && panel.client.is_none());
        assert!(panel.ticket.is_empty() && panel.view.state.is_none());
    }

    #[test]
    fn generation_change_cannot_reuse_a_dirty_edit() {
        let mut panel = NativeGamePanel {
            selected: Some(7),
            generation: Some(1),
            draft: Some(ColorDraft {
                id: 7,
                expected: Revision {
                    generation: 1,
                    tick: 3,
                    edit: 0,
                },
                color: [1; 4],
                dirty: true,
            }),
            ..Default::default()
        };
        panel.sync_inspection(&Inspection {
            revision: Revision {
                generation: 2,
                tick: 3,
                edit: 0,
            },
            ..Default::default()
        });
        assert!(panel.draft.is_none());
        assert_eq!(panel.generation, Some(2));
    }

    #[test]
    fn dirty_color_uses_observed_revision_instead_of_silently_rebasing() {
        use module_engine_host::native_link::ObjectView;
        let revision = Revision {
            generation: 1,
            tick: 3,
            edit: 0,
        };
        let mut panel = NativeGamePanel {
            selected: Some(7),
            generation: Some(1),
            draft: Some(ColorDraft {
                id: 7,
                expected: revision,
                color: [1; 4],
                dirty: true,
            }),
            ..Default::default()
        };
        let state = Inspection {
            revision: Revision {
                generation: 1,
                tick: 3,
                edit: 1,
            },
            object: Some(ObjectView {
                id: 7,
                name: "live".into(),
                color: [2; 4],
                position: [0.; 3],
            }),
            ..Default::default()
        };
        panel.sync_inspection(&state);
        let draft = panel.draft.as_ref().unwrap();
        assert_eq!(draft.expected, revision);
        assert_eq!(draft.color, [1; 4]);
        panel.draft = None;
        panel.sync_inspection(&state);
        assert_eq!(panel.draft.as_ref().unwrap().expected, state.revision);
        assert_eq!(panel.draft.as_ref().unwrap().color, [2; 4]);
    }

    #[test]
    fn real_editor_tool_draw_requires_no_connection_or_project_mutation() {
        let ctx = egui::Context::default();
        let mut panel = NativeGamePanel {
            open: true,
            ..Default::default()
        };
        let mut output = ctx.run_ui(egui::RawInput::default(), |ui| panel.show(ui.ctx()));
        output.textures_delta.clear();
        assert!(panel.client.is_none());
        assert!(panel.view.state.is_none());
        assert!(!panel.allow);
    }
    #[test]
    fn malformed_ticket_does_not_open_a_session_or_expose_the_ticket() {
        let mut panel = NativeGamePanel {
            open: true,
            ticket: "malformed-private-value".into(),
            ..Default::default()
        };
        panel.connect();
        assert!(panel.client.is_none() && panel.error.is_none());
        panel.allow = true;
        panel.connect();
        assert!(panel.client.is_none() && !panel.view.connected);
        assert!(!panel.error.as_ref().unwrap().contains(&panel.ticket));
        let ctx = egui::Context::default();
        let mut output = ctx.run_ui(egui::RawInput::default(), |ui| panel.show(ui.ctx()));
        output.textures_delta.clear();
        assert!(panel.error.is_some());
        panel.disconnect();
        assert!(panel.error.is_none() && panel.ticket.is_empty());
    }

    #[test]
    fn completed_edit_survives_a_missed_ui_refresh_without_rebasing_another_draft() {
        use module_engine_host::native_link::{ObjectView, Receipt};
        let mut panel = NativeGamePanel {
            selected: Some(7),
            generation: Some(1),
            submitted_color: Some(3),
            draft: Some(ColorDraft {
                id: 7,
                expected: Revision {
                    generation: 1,
                    tick: 5,
                    edit: 1,
                },
                color: [5; 4],
                dirty: true,
            }),
            ..Default::default()
        };
        let revision = Revision {
            generation: 1,
            tick: 5,
            edit: 2,
        };
        let sample = |seq| View {
            connected: true,
            receipt: Some(Receipt {
                seq,
                outcome: Outcome::Applied(revision),
            }),
            state: Some(Inspection {
                revision,
                paused: true,
                object: Some(ObjectView {
                    id: 7,
                    name: "pawn".into(),
                    color: [5; 4],
                    position: [0.; 3],
                }),
                ..Default::default()
            }),
            ..Default::default()
        };
        panel.receive(sample(2));
        assert!(panel.draft.as_ref().unwrap().dirty);
        panel.receive(sample(3));
        let draft = panel.draft.as_mut().unwrap();
        assert!(!draft.dirty);
        assert_eq!(draft.expected, revision);
        draft.dirty = true;
        panel.receive(sample(3));
        assert!(panel.draft.as_ref().unwrap().dirty);
    }

    #[test]
    fn disconnect_clears_credentials_and_live_state() {
        let mut panel = NativeGamePanel {
            ticket: "secret".into(),
            allow: true,
            selected: Some(7),
            debug: true,
            ..Default::default()
        };
        panel.disconnect();
        assert!(panel.ticket.is_empty() && !panel.allow && panel.selected.is_none());
        assert!(!panel.debug && panel.view.state.is_none());
    }
}
