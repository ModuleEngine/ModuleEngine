//! Bounded, pipe-driven diagnostic of real packaged game ticks and storage.
//! No authored files or direct save events are synthesized here.
use module_engine_core::GameInput;
use serde_json::{Value, json};
use std::{
    io::{self, BufRead, Read, Write},
    path::Path,
    time::{Duration, Instant},
};

// Only the fixture waits here, outside host.step. Real Player shutdown uses the
// normal command/poll path. A late or failed write never becomes a successful ack.
fn observe_completion(host: &mut module_engine_host::GameHost) -> Result<(), String> {
    let start = Instant::now();
    while host.services.has_pending_effects() {
        if start.elapsed() >= Duration::from_secs(30) {
            return Err("Persistence diagnostic timed out awaiting completion".into());
        }
        host.poll_services();
        if host.services.has_pending_effects() {
            std::thread::sleep(Duration::from_millis(1));
        }
    }
    Ok(())
}

pub fn run(root: &Path, state_root: &Path) -> Result<(), String> {
    run_with_mode(root, state_root, false)
}

pub fn run_with_mode(root: &Path, state_root: &Path, async_saves: bool) -> Result<(), String> {
    if !state_root.is_absolute() {
        return Err("Persistence diagnostic requires an absolute --state-root".into());
    }
    let root = root.canonicalize().map_err(|e| e.to_string())?;
    let state_root = state_root.canonicalize().map_err(|e| e.to_string())?;
    if state_root.starts_with(&root) || root.starts_with(&state_root) {
        return Err("Persistence diagnostic profile must be outside the sealed package".into());
    }
    if !matches!(std::fs::read(state_root.join(".first-slots-fixture")).as_deref(),
        Ok(bytes) if bytes == b"ModuleEngine isolated G1 persistence fixture\n")
    {
        return Err("Persistence diagnostic requires a marked isolated G1 test profile".into());
    }
    let mut host = crate::package::build_headless_save_host(
        &root,
        &state_root,
        crate::composition_at(&root)?,
        |document| {
            let g1 = document.game.as_ref().is_some_and(|game| {
                game.execution
                    .stages
                    .iter()
                    .flat_map(|stage| &stage.nodes)
                    .any(|node| node.module == "g1.rules")
            });
            if !g1 || !document.custom_sources.is_empty() {
                return Err(
                    "Persistence diagnostic supports only the packaged stock G1 fixture".into(),
                );
            }
            Ok(())
        },
    )?;
    if async_saves {
        host = host.with_async_saves()?;
    }
    let snapshot = |host: &module_engine_host::GameHost| {
        json!({
            "process_id":std::process::id(), "tick":host.session.state().tick,"device":host.device,
            "renderer":host.has_renderer(), "preferences":host.player_preferences_diagnostics(),
            "module_data":host.session.state().module_data,
            "services":host.services.diagnostics(), "game":host.game_diagnostics(),
            "control":host.session.state().control,
        })
    };
    let emit = |value: Value| -> Result<(), String> {
        let mut output = io::stdout().lock();
        serde_json::to_writer(&mut output, &value).map_err(|e| e.to_string())?;
        writeln!(output)
            .and_then(|_| output.flush())
            .map_err(|e| e.to_string())
    };
    emit(json!({"ready":snapshot(&host)}))?;
    let mut input = io::stdin().lock();
    loop {
        let mut line = String::new();
        let count = input
            .by_ref()
            .take(1_048_577)
            .read_line(&mut line)
            .map_err(|e| e.to_string())?;
        if count == 0 {
            break;
        }
        if count > 1_048_576 || !line.ends_with('\n') {
            return Err("Persistence diagnostic input exceeds 1 MiB or lacks newline".into());
        }
        let input: GameInput = serde_json::from_str(&line).map_err(|e| e.to_string())?;
        let confirmed_reset = input.actions.len() == 1
            && input.pressed("g1.reset_progress")
            && input.action_values.len() == 1
            && input.action_values.get("g1.confirm_reset") == Some(&Value::Bool(true));
        if input.restart
            || (input.pressed("g1.next") && input.actions.len() != 1)
            || !input.values.is_empty()
            || (!input.action_values.is_empty() && !confirmed_reset)
            || input.actions.iter().any(|action| {
                !matches!(
                    action.as_str(),
                    "g1.play"
                        | "g1.north"
                        | "g1.east"
                        | "g1.south"
                        | "g1.west"
                        | "g1.continue"
                        | "g1.next"
                        | "g1.undo"
                        | "g1.reset_progress"
                )
            })
        {
            return Err("Persistence diagnostic accepts only bounded stock G1 actions".into());
        }
        let started = Instant::now();
        let result = host.step(1. / 60., &input);
        let step_ms = started.elapsed().as_secs_f64() * 1000.;
        let pending = host.services.has_pending_effects();
        if async_saves {
            observe_completion(&mut host)?;
        }
        let through_completion_ms = started.elapsed().as_secs_f64() * 1000.;
        emit(json!({
            "step_error": result.err(),
            "snapshot": snapshot(&host),
            "pending_after_step": pending,
            "unsaved_after_completion": host.services.has_unsaved_effects(),
            "step_ms": step_ms,
            "through_completion_ms": through_completion_ms,
        }))?;
    }
    Ok(())
}
