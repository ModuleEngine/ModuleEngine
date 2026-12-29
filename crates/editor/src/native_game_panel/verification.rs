//! Two-process Editor check on a private CI display. The game owns the world.
use super::{Action, NativeGamePanel, Outcome, Revision};
use eframe::egui;
use serde_json::{Value, json};
use std::io::Read;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Scenario {
    ticket: String,
    object: u64,
    color: [u8; 4],
    first_tick: u64,
}

type WindowOutcome = Arc<Mutex<Option<Result<Value, String>>>>;

#[derive(Clone, Copy, Debug)]
enum Step {
    Running,
    Pause,
    Apply(Revision),
    Show(Revision, u64),
    Reconnect(Revision),
    Resume(Revision),
    Finish(Revision, u64),
}

struct Check {
    panel: NativeGamePanel,
    scenario: Scenario,
    game: Option<u64>,
    step: Step,
    frames: u64,
    deadline: Instant,
    result: WindowOutcome,
}

impl Check {
    fn connect(&mut self) -> Result<(), String> {
        self.panel.ticket.clone_from(&self.scenario.ticket);
        self.panel.allow = true;
        self.panel.connect();
        if self.panel.allow || !self.panel.ticket.is_empty() {
            return Err("The native panel did not accept the local game".into());
        }
        self.panel.selected = Some(self.scenario.object);
        self.panel
            .client
            .as_ref()
            .ok_or("No native game client")?
            .select(self.panel.selected, false)
    }

    fn advance(&mut self) -> Result<Option<Value>, String> {
        if Instant::now() >= self.deadline {
            return Err(format!("Native panel timed out in {:?}", self.step));
        }
        if self.panel.error.is_some()
            || matches!(
                self.panel.view.receipt.as_ref().map(|r| &r.outcome),
                Some(Outcome::Refused(_) | Outcome::Failed(_))
            )
        {
            return Err(format!("Native panel command failed in {:?}", self.step));
        }
        if !self.panel.view.connected || self.panel.command_pending() {
            return Ok(None);
        }
        let Some(state) = self.panel.view.state.as_ref() else {
            return Ok(None);
        };
        let Some(object) = state
            .object
            .as_ref()
            .filter(|o| o.id == self.scenario.object)
        else {
            return Ok(None);
        };
        let id = self.panel.view.game_id;
        if *self.game.get_or_insert(id) != id || state.closing_for_save {
            return Err("Native game session changed during the check".into());
        }
        let rev = state.revision;
        let applied = self
            .panel
            .view
            .receipt
            .as_ref()
            .and_then(|r| match &r.outcome {
                Outcome::Applied(at) => Some(*at),
                _ => None,
            });
        match self.step {
            Step::Running if !state.paused && rev.tick >= self.scenario.first_tick => {
                self.panel.submit(rev, Action::Pause);
                self.step = Step::Pause;
            }
            Step::Pause if state.paused && applied == Some(rev) => {
                if object.color == self.scenario.color {
                    return Err("The probe color is already in use".into());
                }
                self.panel.submit(
                    rev,
                    Action::SetColor {
                        id: self.scenario.object,
                        color: self.scenario.color,
                    },
                );
                self.step = Step::Apply(rev);
            }
            Step::Apply(before) if applied == Some(rev) => {
                if !state.paused
                    || object.color != self.scenario.color
                    || rev.tick != before.tick
                    || rev.generation != before.generation
                    || rev.edit != before.edit + 1
                {
                    return Err("Unexpected live edit or tick".into());
                }
                self.step = Step::Show(rev, self.frames);
            }
            Step::Show(at, frames) if self.frames > frames && rev == at => {
                self.panel.disconnect();
                if self.panel.selected.is_some() || self.panel.draft.is_some() {
                    return Err("Panel retained a stale selection".into());
                }
                self.connect()?;
                self.step = Step::Reconnect(at);
            }
            Step::Reconnect(at) => {
                if !state.paused || rev != at || object.color != self.scenario.color {
                    return Err("Reconnected Inspector lost the applied runtime edit".into());
                }
                self.panel.submit(rev, Action::Resume);
                self.step = Step::Resume(at);
            }
            Step::Resume(at) if !state.paused && rev.tick > at.tick => {
                if !applied.is_some_and(|ack| {
                    ack.generation == at.generation
                        && ack.edit == at.edit + 1
                        && ack.tick == at.tick
                }) || rev.generation != at.generation
                    || rev.edit != at.edit + 1
                {
                    return Err("Resume did not acknowledge the expected revision".into());
                }
                self.step = Step::Finish(at, self.frames);
            }
            Step::Finish(at, frames) if self.frames > frames => {
                return Ok(Some(json!({
                    "object": self.scenario.object, "paused_tick": at.tick, "resumed_tick": rev.tick,
                    "edit": at.edit, "reconnected": true, "panel_submissions": self.frames
                })));
            }
            _ => {}
        }
        Ok(None)
    }
}

impl module_engine_native_ui::NativeApp for Check {
    fn ui(&mut self, ui: &mut egui::Ui, _window: &module_engine_native_ui::Window) {
        self.panel.show(ui.ctx());
        let result = match self.advance() {
            Ok(None) => {
                ui.ctx().request_repaint_after(Duration::from_millis(25));
                return;
            }
            Ok(Some(report)) => Ok(report),
            Err(error) => Err(error),
        };
        self.panel.disconnect();
        let mut terminal = self.result.lock().unwrap();
        if terminal.is_none() {
            *terminal = Some(result);
        }
        ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close);
    }

    fn frame_presented(&mut self, _: module_engine_native_ui::WindowPresentation) {
        self.frames += 1;
    }
}

pub(crate) fn run() -> Result<(), String> {
    let mut input = Vec::new();
    std::io::stdin()
        .lock()
        .take(1025)
        .read_to_end(&mut input)
        .map_err(|_| "Expected a private scenario on standard input")?;
    if input.len() > 1024 || input.is_empty() {
        return Err("Missing or oversized native panel scenario".into());
    }
    let scenario: Scenario =
        serde_json::from_slice(&input).map_err(|_| "Invalid native panel scenario")?;
    drop(input);
    let result = Arc::new(Mutex::new(None));
    let terminal = Arc::clone(&result);
    module_engine_native_ui::run(
        crate::project::source_root(),
        egui::ViewportBuilder::default()
            .with_title("ModuleEngine / Native Inspector check")
            .with_position([1940., 20.])
            .with_inner_size([640., 800.])
            .with_active(false),
        move |ctx, _, _| {
            crate::app::configure_style(ctx);
            let mut check = Check {
                panel: NativeGamePanel {
                    open: true,
                    ..Default::default()
                },
                scenario,
                game: None,
                step: Step::Running,
                frames: 0,
                deadline: Instant::now() + Duration::from_secs(35),
                result: terminal,
            };
            check.connect()?;
            Ok(Box::new(check))
        },
    )?;
    let report = result
        .lock()
        .unwrap()
        .take()
        .ok_or("Inspector window closed before the final sample")??;
    println!("{report}");
    Ok(())
}
