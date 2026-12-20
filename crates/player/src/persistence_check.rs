//! Bounded, pipe-driven diagnostic of real packaged game ticks and storage.
//! No authored files or direct save events are synthesized here.
use module_engine_core::GameInput;
use serde_json::{Value, json};
use std::{
    io::{self, BufRead, Read, Write},
    path::Path,
};

pub fn run(root: &Path, state_root: &Path) -> Result<(), String> {
    if !state_root.is_absolute() {
        return Err("Persistence diagnostic requires an absolute --state-root".into());
    }
    let mut host =
        crate::package::build_package_host_with_state_root(root, false, true, Some(state_root))?;
    let snapshot = |host: &module_engine_host::GameHost| {
        json!({
            "process_id":std::process::id(), "tick":host.session.state().tick,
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
        let result = host.step(1. / 60., &input);
        emit(json!({"step_error":result.err(), "snapshot":snapshot(&host)}))?;
    }
    Ok(())
}
